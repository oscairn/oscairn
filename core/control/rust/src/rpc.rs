// SPDX-License-Identifier: AGPL-3.0-or-later
//! The JSON-RPC adapter, as the C++ `JsonRpc` it replaced: limits, batches,
//! requests and notifications, the error shape and codes, and an app's connection held to its
//! grants. An unknown method answers "Method not found" (-32601).

use crate::json::{self, Value};
use crate::session::{
    functions_from, nonzero, pedals_from, pedals_json, role_name, valid_scene_select, Boxes, Change, ChangeKind, DeviceRule, HostError, InputKind, Lamp, MusicalKey, NoteZone, OffMode, PadMap, Part,
    PartInput, PartMidiOut, ReplaceError, Session, SplitKind, DEVICE_MATCHES, DEVICE_RULE_KINDS, PADS, PAD_BANKS, PAD_SCALES, SPLIT_MARK,
};
use crate::transport::{ClockSource, TempoCurve};
use oscairn_engine_core::graph::Connection;
use std::collections::BTreeMap;

mod apps;
mod assets;
mod assignments;
mod budget;
mod controllers;
mod controls;
mod audition;
mod export;
mod performance;
mod library;
mod packages_install;
mod packages_read;
mod packages_uninstall;
mod plugins;
#[cfg(feature = "lv2")]
mod properties;
mod recording;
mod repositories;
mod scenes;
mod trust;
mod update;
mod versions;
pub(crate) use recording::ExportJobs;
pub use apps::AppRelay;
pub(crate) use controls::curve_from;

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
pub(crate) const PLAY: u32 = 1;
pub(crate) const EDIT: u32 = 2;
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
    ("ports.list", 0),
    ("status", 0),
    ("apps.connect", 0),
    ("apps.request", 0),
    ("apps.answer", 0),
    ("apps.pong", 0),
    ("apps.registerSource", PLAY),
    ("apps.registerAudio", PLAY),
    ("apps.unregisterAudio", PLAY),
    ("apps.setAudio", PLAY | EDIT),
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
    ("widgets.data", PLAY | EDIT),
    ("ui.channels", PLAY | EDIT),
    ("ui.read", PLAY | EDIT),
    ("ui.send", PLAY | EDIT),
    ("ui.performance", PLAY | EDIT),
    ("pads.get", PLAY | EDIT),
    ("assignments.get", PLAY | EDIT),
    ("assignments.link", EDIT),
    ("assignments.latch", EDIT),
    ("assignments.reset", EDIT),
    ("assignments.takeUp", EDIT),
    ("assignments.controls", PLAY | EDIT),
    ("input.get", PLAY | EDIT),
    ("input.set", EDIT),
    ("play.get", PLAY | EDIT),
    ("play.set", EDIT),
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
    ("graph.offMode", EDIT),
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
    ("parts.group", EDIT),
    ("parts.ungroup", EDIT),
    ("parts.groupName", EDIT),
    ("parts.groupKnob", EDIT),
    ("parts.moveTo", EDIT),
    ("parts.copyTo", EDIT),
    ("parts.share", EDIT),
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
    ("wires.splice", EDIT),
    ("wires.channels", EDIT),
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
    ("controls.addMorph", EDIT),
    ("controls.copyMorph", EDIT),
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
    ("performance.new", LIBRARY),
    ("performance.reload", LIBRARY),
    ("performance.prepare", LIBRARY),
    ("performance.warmth", LIBRARY),
    ("performance.export", LIBRARY),
    ("parts.exportSound", LIBRARY),
    ("performance.info", LIBRARY),
    ("performance.setInfo", LIBRARY),
    ("performance.contents", LIBRARY),
    ("performance.import", LIBRARY),
    ("performance.importBlock", LIBRARY),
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
    ("assets.items", LIBRARY),
    ("assets.chosen", LIBRARY),
    ("assets.choose", EDIT),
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
    ("packages.findItem", SYSTEM),
    ("packages.lookup", SYSTEM),
    ("packages.install", SYSTEM),
    ("packages.addPart", SYSTEM),
    ("packages.removePart", SYSTEM),
    ("packages.job", SYSTEM),
    ("packages.cancel", SYSTEM),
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
    ("plugins.compatibilityReport", SYSTEM),
    ("plugins.upgradeItems", SYSTEM),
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
    ("controllers.sceneSelect", SYSTEM),
    ("controllers.resetShift", PLAY | EDIT | SYSTEM),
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
    ("apps.started", SYSTEM),
    ("apps.failed", SYSTEM),
    ("apps.removeData", SYSTEM),
    ("memory.lock", SYSTEM),
    ("memory.letGo", SYSTEM),
    ("memory.unlock", SYSTEM),
    ("memory.shell", SYSTEM),
    ("memory.state", SYSTEM),
    ("memory.release", SYSTEM),
    ("engine.timing", SYSTEM),
    ("settings.keepTempo", EDIT),
    ("settings.usbLevel", EDIT),
    ("settings.usbOutput", EDIT),
    ("audio.outputMode", EDIT),
    ("audio.outputMirrors", EDIT),
];

pub(crate) fn grant(name: &str) -> Option<u32> {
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
    ("performance.importBlock", "directory"),
    ("performance.export", "file"),
    ("parts.exportSound", "file"),
    ("library.export", "file"),
    ("library.exportLibrary", "file"),
    ("library.addFolder", "folder"),
    ("library.removeFolder", "folder"),
    ("record.export", "folder"),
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

/// The topics of an app's `subscribe`, each held to the permission it needs.
fn topics_permitted(granted: u32, method: &str, p: &Value) -> Result<()> {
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
    Ok(())
}

/// What a plugin UI's connection may call (RFC 0048, "How a plugin's UI runs on a device"): its own plugin's parameters
/// and UI channels. Its permissions still apply on top (`permitted`).
const NODE_METHODS: [&str; 10] = ["params.list", "params.get", "params.set", "params.text", "params.gesture", "widgets.data", "ui.channels", "ui.read", "ui.send", "ui.performance"];

/// A call on a connection bound to `scope`: one of NODE_METHODS, every node it names that one, and for `ui.performance`
/// only the performance inputs its manifest declared (`inputs` bitmask over `oscairn_package::ui::INPUTS`).
fn scoped(session: &Session, scope: u32, inputs: u8, method: &str, p: &Value) -> Result<()> {
    let refused = || Failure::with_data(-32008, format!("{method} is not open to a plugin's UI: it reaches its own plugin only"), r#"{"permissions":[]}"#);
    if !NODE_METHODS.contains(&method) {
        return Err(refused());
    }
    let mut named = vec![p.member("node")];
    if matches!(method, "params.get" | "params.set") {
        named = array(p.member("values"), 128, 1)?.iter().map(|v| v.member("node")).collect();
    }
    for v in named {
        // A number is compared as it is (a node not there is the method's to refuse); a name is looked up,
        // and any missing-name error is mapped to refused() so a plugin UI cannot probe other node names.
        let id = if let Some(Value::String(_)) = v { node(session, v).map_err(|_| refused())? } else { integer(v, u32::MAX)? };
        if id != scope {
            return Err(refused());
        }
    }
    if method == "ui.performance" {
        for item in array(p.member("inputs"), oscairn_package::ui::INPUTS.len(), 1)? {
            if let Value::String(name) = item {
                if let Some(bit) = oscairn_package::ui::INPUTS.iter().position(|&n| n == name) {
                    if inputs & (1u8 << bit) == 0 {
                        return Err(Failure::with_data(
                            -32008,
                            format!("ui.performance {name} is not declared in this plugin UI's manifest"),
                            r#"{"permissions":[]}"#,
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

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
    // Only the person confirms what an app may do (#710), through the trusted client: an app never gives itself a grant.
    if matches!(method, "library.install" | "packages.install" | "packages.addPart") && p.member("grant").is_some() {
        return Err(Failure::with_data(-32008, format!("{method} takes no grant from an app: only the person confirms what an app may do"), r#"{"permissions":[]}"#));
    }
    topics_permitted(granted, method, p)?;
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
        matches!(method, "performance.load" | "performance.prepare" | "performance.warmth" | "budget.estimate" | "performance.contents" | "performance.import" | "performance.importBlock");
    let web = method.starts_with("packages.") && (text.starts_with("https://") || text.starts_with("http://"));
    let preset = method == "sounds.prepare" && p.member("preset").is_some(); // a preset's URI may name a file
    let path_type = method == "properties.set" && matches!(p.member("value").and_then(|v| v.member("type")), Some(Value::String(t)) if t == "path");
    // packages.setDeviceRepositories names its repositories in a list: each address a web one, never a folder's path.
    let folder_repository = method == "packages.setDeviceRepositories"
        && matches!(p.member("repositories"), Some(Value::Array(list)) if list.iter().any(|r| match r.member("address") {
            Some(Value::String(a)) => !(a.starts_with("https://") || a.starts_with("http://")),
            Some(_) => true,
            None => false,
        }));
    let in_library = if let Some(Value::Array(_)) = v { listed.iter().all(|m| session.in_library(m)) } else { reads && session.in_library(text) };
    if (v.is_some() && !web && !in_library) || preset || folder_repository || path_type {
        return Err(Failure::with_data(-32008, format!("{method} takes no file path from an app"), r#"{"permissions":[]}"#));
    }
    // Replacing what is installed (an older version, an unsigned library) is the user's own choice, never an app's.
    if method == "packages.install" && matches!(p.member("replace"), Some(Value::Bool(true))) {
        return Err(Failure::with_data(
            -32008,
            "packages.install takes no replace from an app: replacing what is installed is the user's choice".to_string(),
            r#"{"permissions":[]}"#,
        ));
    }
    Ok(())
}

const HELLO: &str = r#"{"protocolVersion":1,"server":"oscairn","capabilities":["performance.save","performance.load","performance.reload","performance.prepare","performance.warmth","performance.reopen","performance.export","budget.set","budget.forget","budget.estimate","performance.info","performance.setInfo","library.query","library.favorite","library.tag","library.edit","library.copy","library.export","library.exportLibrary","setlists.get","setlists.save","library.types","library.folders","library.addFolder","library.removeFolder","audition.start","audition.stop","audition.switch","audition.get","record.start","record.stop","record.get","record.takes","library.rescan","library.contents","library.install","library.libraries","library.uninstall","library.delete","library.save","library.load","parts.saveSound","parts.loadSound","parts.fromSound","parts.exportSound","performance.contents","performance.import","state.info","state.save","window.info","window.show","presets.list","properties.list","properties.get","properties.set","properties.request","sounds.get","sounds.prepare","sounds.select","sounds.discard","sounds.presets","assets.register","assets.import","assets.libraries","assets.uninstall","assets.collect","session.status","engine.attach","engine.release","engine.timing","params.list","params.get","params.set","params.text","params.gesture","ui.channels","ui.read","ui.send","ui.performance","graph.audio-routing","graph.get","graph.add","effects.create","effects.resources","instruments.share","graph.remove","graph.replace","graph.connect","graph.disconnect","graph.map","graph.unmap","graph.commit","graph.offMode","parts.add","parts.remove","parts.insert","parts.removeNode","parts.move","parts.addSplit","parts.removeSplit","parts.addLane","parts.removeLane","parts.lane","parts.input","parts.output","parts.send","parts.level","parts.name","parts.solo","parts.pan","master.set","graph.role","parts.meters","wires.meters","edit.undo","edit.redo","edit.history","wires.connect","wires.disconnect","wires.splice","wires.channels","wires.enable","graph.enable","wires.mix","wires.zones","scenes.add","scenes.store","scenes.select","scenes.remove","scenes.name","scenes.scope","scenes.transition","scenes.tempo","scenes.untouched","controls.add","controls.remove","controls.name","controls.targets","controls.source","controls.set","subscribe","unsubscribe","transport.get","transport.set","notes.send","notes.controller","notes.panic","midi.ignore","controllers.set","controllers.view","controllers.get","controllers.inputs","controllers.choose","controllers.ignore","controllers.sceneSelect","controllers.resetShift","pads.get","pads.set","pads.play","pads.pressure","assignments.get","assignments.set","assignments.link","assignments.latch","assignments.reset","assignments.takeUp","assignments.controls","input.get","input.set","play.get","play.set","parts.midiOut","trust.list","trust.set","trust.remove","packages.list","packages.findItem","packages.install","packages.addPart","packages.removePart","packages.job","packages.cancel","packages.installed","packages.removal","packages.uninstall","packages.preinstalled","packages.repositories","packages.addRepository","packages.removeRepository","packages.enableRepository","packages.setDeviceRepositories","keys.list","keys.make","memory.release","record.retro","record.delete","record.rename","record.play","record.storage","record.export","record.exportJob","record.exportCancel","harmony.get","harmony.set","hardware.capabilities","audio.devices","audio.set","audio.outputMode","audio.outputMirrors","panel.lamps","settings.keepTempo","settings.usbLevel","settings.usbOutput","apps.registerSource","apps.registerAudio","apps.unregisterAudio","apps.setAudio","ports.list","system.rolandNextBoot","system.reset"],"limits":{"messageBytes":65536,"depth":32,"batch":64,"parameterChanges":128}}"#;

fn host_failure(e: HostError) -> Failure {
    match e {
        HostError::Invalid(m) => Failure::new(-32602, m),
        HostError::Failed(m) => Failure::new(-32005, m),
    }
}

fn backup(method: &str, params: String) -> Result<String> {
    let home = crate::files::data_home().map_err(|e| Failure::new(-32005, e))?;
    oscairn_package::backup::jobs::answer(&home, method.strip_prefix("system.").unwrap_or(method), &format!("{{{params}}}"))
        .map_err(|(code, message, reason)| Failure::with_data(code, message, if reason.is_empty() { "null".into() } else { format!(r#"{{"reason":{}}}"#, json::quote(&reason)) }))
}

fn invoke(session: &mut Session, client: &mut JsonRpc, relay: Option<&mut (dyn AppRelay + '_)>, method: &str, p: &Value) -> Result<String> {
    if let Some(granted) = client.permissions {
        permitted(session, granted, method, p)?;
    }
    if let Some(scope) = client.node {
        scoped(session, scope, client.inputs, method, p)?;
    }
    match method {
        "session.hello" => {
            fields(p, &[])?;
            Ok(HELLO.to_owned())
        }
        "session.status" => {
            fields(p, &[])?;
            Ok(session_status_json(session))
        }
        "transport.get" => {
            fields(p, &[])?;
            Ok(transport(session))
        }
        "transport.set" => transport_set(session, p),
        // Ableton Link (RFC 0012 step 3). No app's: it opens a port on the network.
        "link.get" => {
            fields(p, &[])?;
            Ok(session.link_json())
        }
        "link.set" => {
            fields(p, &["interfaces", "startStopSync"])?;
            let (interfaces, sync) = (p.member("interfaces"), p.member("startStopSync"));
            if interfaces.is_none() && sync.is_none() {
                return Err(invalid("No Link fields supplied"));
            }
            let sync = if sync.is_some() { Some(boolean(sync)?) } else { None };
            session.set_link(interfaces, sync).map_err(|e| Failure::new(-32005, e))?;
            Ok(session.link_json())
        }
        "notes.send" => notes_send(session, client, p),
        "notes.panic" => {
            fields(p, &[])?;
            session.all_notes_off();
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "notes.controller" => {
            fields(p, &["controller", "value", "channel", "input"])?;
            let controller = integer(p.member("controller"), 119)?;
            let value = integer(p.member("value"), 127)?;
            let channel = if p.member("channel").is_some() { integer(p.member("channel"), 15)? } else { 0 };
            let input = if p.member("input").is_some() { string(p.member("input"))? } else { "" };
            if p.member("input").is_some() && input.is_empty() {
                return Err(invalid("Empty input name"));
            }
            own_input(session, client, input)?;
            if !session.controller_from(controller as i32, value as i32, channel as i32, input).map_err(|e| invalid(&e))? {
                return Err(Failure::new(-32005, "UI note queue full; emergency release scheduled"));
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "midi.ignore" => {
            fields(p, &["inputs"])?;
            let mut names = Vec::new();
            for t in array(p.member("inputs"), 64, 0)? {
                names.push(string(Some(t))?.to_owned());
            }
            session.ignore_midi_inputs(names);
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "subscribe" | "unsubscribe" => client.subscribe(session.change_sequence(), method, p),
        // The Rust hardware service is a direct Rust dependency; no C++ hardware face is needed here.
        "hardware.capabilities" => {
            fields(p, &[])?;
            Ok(oscairn_hardware_timeline::service::current().json())
        }
        "audio.devices" | "audio.set" => {
            let mut setting = crate::session::AudioSetting::default();
            if method == "audio.set" {
                fields(p, &["output", "input", "sampleRate", "bufferSize"])?;
                if p.member("output").is_some() {
                    setting.output = Some(string(p.member("output"))?.to_owned());
                }
                if p.member("input").is_some() {
                    setting.input = Some(string(p.member("input"))?.to_owned());
                }
                if p.member("sampleRate").is_some() {
                    setting.sample_rate = Some(f64::from(integer(p.member("sampleRate"), u32::MAX)?));
                }
                if p.member("bufferSize").is_some() {
                    setting.buffer_size = Some(integer(p.member("bufferSize"), u32::MAX)?);
                }
            } else {
                fields(p, &[])?;
            }
            let d = (if method == "audio.set" { session.set_audio(&setting) } else { session.audio_devices() })
                .map_err(host_failure)?;
            let list = |devices: &[crate::session::AudioDevice]| {
                let out: Vec<String> = devices
                    .iter()
                    .map(|a| {
                        let rates: Vec<String> = a.sample_rates.iter().map(|&r| encode(r)).collect();
                        let sizes: Vec<String> = a.buffer_sizes.iter().map(u32::to_string).collect();
                        format!(r#"{{"name":{},"sampleRates":{},"bufferSizes":{}}}"#, json::quote(&a.name), join(&rates), join(&sizes))
                    })
                    .collect();
                join(&out)
            };
            Ok(format!(
                r#"{{"outputs":{},"inputs":{},"output":{},"input":{},"sampleRate":{},"bufferSize":{},"source":{},"fixed":{},"notice":{}}}"#,
                list(&d.outputs),
                list(&d.inputs),
                json::quote(&d.output),
                json::quote(&d.input),
                encode(d.sample_rate),
                d.buffer_size,
                json::quote(&d.source),
                if d.fixed { "true" } else { "false" },
                json::quote(&d.notice)
            ))
        }
        // Global Main Out folding mode (#1013): stereo, mono-sum, or left-only. With `mode` it saves and applies it;
        // without one it answers the current mode.
        "audio.outputMode" => {
            if p.member("mode").is_some() {
                fields(p, &["mode"])?;
                let raw = string(p.member("mode"))?;
                let mode = crate::session::OutputMode::parse(raw).ok_or_else(|| invalid("mode is stereo, mono-sum or left-only"))?;
                session.set_output_mode(mode).map_err(|e| Failure::new(-32005, e))?;
                return Ok(format!(r#"{{"accepted":true,"mode":"{}"}}"#, mode.as_str()));
            }
            fields(p, &[])?;
            Ok(format!(r#"{{"mode":"{}"}}"#, session.output_mode().as_str()))
        }
        // Per-output-port Main mirroring (#1032): extra output ports (`port >= 1`) can either be `"independent"`
        // or `"mirrorMain"` (mirroring Main Out post-master / post-`OutputMode`).
        "audio.outputMirrors" => {
            let reply = |session: &Session, accepted: bool| {
                let mask = session.output_mirrors();
                let ports = session.graph().output_ports();
                let mirrors: Vec<String> = (1..ports.len().min(64))
                    .filter(|&i| (mask >> i) & 1 != 0)
                    .map(|i| i.to_string())
                    .collect();
                let port_items: Vec<String> = ports
                    .iter()
                    .enumerate()
                    .map(|(idx, port)| {
                        let mode = if idx == 0 {
                            "main"
                        } else if idx < 64 && ((mask >> idx) & 1 != 0) {
                            "mirrorMain"
                        } else {
                            "independent"
                        };
                        format!(
                            r#"{{"id":{},"name":{},"channels":{},"mode":"{mode}"}}"#,
                            port.id,
                            json::quote(session.output_port_name(port.id).unwrap_or_default()),
                            port.channels
                        )
                    })
                    .collect();
                if accepted {
                    format!(r#"{{"accepted":true,"mirrors":[{}],"ports":[{}]}}"#, mirrors.join(","), port_items.join(","))
                } else {
                    format!(r#"{{"mirrors":[{}],"ports":[{}]}}"#, mirrors.join(","), port_items.join(","))
                }
            };
            if p.member("port").is_some() || p.member("mode").is_some() {
                fields(p, &["port", "mode"])?;
                let port = integer(p.member("port"), u32::MAX)?;
                let mode = string(p.member("mode"))?;
                let mirror = match mode {
                    "independent" => false,
                    "mirrorMain" => true,
                    _ => return Err(invalid("mode is independent or mirrorMain")),
                };
                let count = session.graph().output_ports().len();
                if !(1..64).contains(&port) || (port as usize) >= count {
                    return Err(invalid("port must name an extra output port (1..outputPorts)"));
                }
                session.set_output_mirror(port, mirror).map_err(|e| Failure::new(-32005, e))?;
                return Ok(reply(session, true));
            }
            fields(p, &[])?;
            Ok(reply(session, false))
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
                    let f = std::fs::File::create(path).map_err(|_| Failure::new(-32005, format!("cannot write {}", path.display())))?;
                    f.sync_all().map_err(|_| Failure::new(-32005, format!("cannot sync {}", path.display())))?;
                } else {
                    remove(path).map_err(|words| Failure::new(-32005, format!("cannot remove {}: {words}", path.display())))?;
                }
                // Flush the parent directory entry too so an immediate hard power-off keeps the change (#931).
                if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    if let Ok(d) = std::fs::File::open(dir) {
                        let _ = d.sync_all();
                    }
                }
            }
            Ok(format!(r#"{{"supported":true,"set":{}}}"#, path.try_exists().unwrap_or(false)))
        }
        // System updates, done outside the engine's chroot. Not in GRANTS: only the person updates the system.
        "system.update" => update::update(p),
        // Factory reset, done by the engine at its next start (core/factory-reset). Not in GRANTS: only the person resets.
        "system.reset" => {
            fields(p, &["set"])?;
            let data = crate::files::data_home().map_err(|e| Failure::new(-32005, e))?;
            if p.member("set").is_some() {
                let mode = match string(p.member("set"))? {
                    "none" => None,
                    word => Some(oscairn_factory_reset::Mode::parse(word).ok_or_else(|| invalid("set is none, settings or everything"))?),
                };
                oscairn_factory_reset::request(&data, mode).map_err(|e| Failure::new(-32005, e))?;
            }
            Ok(format!(r#"{{"pending":"{}"}}"#, oscairn_factory_reset::pending(&data).map_or("none", oscairn_factory_reset::Mode::word)))
        }
        // Backup and restore (RFC 0038): the work is a job on a thread of its own (core/package/rust/src/backup/jobs.rs).
        "system.backupJob" | "system.backupCancel" => {
            fields(p, &["job"])?;
            backup(method, format!(r#""job":{}"#, integer(p.member("job"), u32::MAX)?))
        }
        // The packages a restored backup names that are not here, for Settings to install (RFC 0038, "Restoring").
        "system.restorePackages" => {
            fields(p, &["forget"])?;
            backup(method, if p.member("forget").is_some() { format!(r#""forget":{}"#, boolean(p.member("forget"))?) } else { String::new() })
        }
        "system.backup" | "system.restoreRead" | "system.restore" => {
            fields(
                p,
                match method {
                    "system.backup" => &["folder", "profile", "passphrase", "encrypt"],
                    "system.restore" => &["folder", "profile", "settings", "passphrase", "keys"],
                    _ => &["folder", "profile", "passphrase"],
                },
            )?;
            let mut params = format!(r#""folder":{},"profile":{}"#, json::quote(string(p.member("folder"))?), json::quote(string(p.member("profile"))?));
            if method == "system.restore" {
                params += &format!(r#","settings":{}"#, boolean(p.member("settings"))?);
            }
            for flag in ["encrypt", "keys"] {
                if p.member(flag).is_some() {
                    params += &format!(r#","{flag}":{}"#, boolean(p.member(flag))?);
                }
            }
            if p.member("passphrase").is_some() {
                params += &format!(r#","passphrase":{}"#, json::quote(string(p.member("passphrase"))?));
            }
            if method != "system.restoreRead" && session.transport_state().playing {
                return Err(Failure::with_data(-32005, "Stop the transport first", r#"{"reason":"playing"}"#));
            }
            backup(method, params)
        }
        "graph.get" => {
            fields(p, &["saved"])?;
            if p.member("saved").is_some() && boolean(p.member("saved"))? {
                let saved = session.saved_graph();
                return Ok(format!(
                    r#"{{"parts":{},"wires":{},"disabled":{}}}"#,
                    join(&saved.parts.iter().map(part_json).collect::<Vec<_>>()),
                    join(&saved.wires.iter().map(|w| wire_json(w, session.graph().output_ports())).collect::<Vec<_>>()),
                    join(&saved.disabled.iter().map(u32::to_string).collect::<Vec<_>>())
                ));
            }
            Ok(graph_json(session))
        }
        "effects.create" => {
            fields(p, &["name", "source"])?;
            let name = node_name(p)?;
            let source = node(session, p.member("source"))?;
            if !name.is_empty() && session.node_id(name).is_some() {
                return Err(invalid(&format!("duplicate node name: {name}")));
            }
            let id = session.add_effect_context(name, source).map_err(|e| Failure::new(-32004, &e))?;
            Ok(format!(r#"{{"node":{id}}}"#))
        }
        "effects.resources" => {
            fields(p, &["node"])?;
            let n = node(session, p.member("node"))?;
            match session.effect_resources(n).map_err(|e| invalid(&e))? {
                None => Ok("null".into()),
                Some(r) => Ok(format!(
                    r#"{{"sharedBytes":{},"contextBytes":{},"capacity":{},"prepared":{},"tailActive":{}}}"#,
                    r.shared_bytes, r.context_bytes, r.capacity, r.prepared, r.tail_active
                )),
            }
        }
        "graph.add" => {
            fields(p, &["name", "path", "pluginId"])?;
            let name = node_name(p)?;
            let path = string(p.member("path"))?;
            let plugin = if p.member("pluginId").is_some() { string(p.member("pluginId"))? } else { "" };
            if path.is_empty() || path.contains('\0') {
                return Err(invalid("Invalid plugin path"));
            }
            // Session::add's invalid_argument: a name taken.
            if !name.is_empty() && session.node_id(name).is_some() {
                return Err(invalid(&format!("duplicate node name: {name}")));
            }
            let new = session.add_block(name, path, plugin).map_err(|e| Failure::new(-32004, &e))?;
            let mut out = format!(r#"{{"node":{}"#, new.node);
            for (field, said) in [("init", &new.init), ("notice", &new.notice)] {
                if !said.is_empty() {
                    out += &format!(r#","{field}":{}"#, json::quote(said));
                }
            }
            Ok(out + "}")
        }
        "instruments.share" => {
            fields(p, &["name", "source"])?;
            let name = node_name(p)?;
            let source = node(session, p.member("source"))?;
            if !name.is_empty() && session.node_id(name).is_some() {
                return Err(invalid(&format!("duplicate node name: {name}")));
            }
            let id = session.share_instrument(name, source).map_err(|e| Failure::new(-32004, &e))?;
            Ok(format!(r#"{{"node":{id}}}"#))
        }
        "graph.replace" => {
            fields(p, &["node", "path", "pluginId", "preset"])?;
            let path = string(p.member("path"))?;
            if path.is_empty() || path.contains('\0') {
                return Err(invalid("Invalid plugin path"));
            }
            let n = node(session, p.member("node"))?;
            let plugin_id = string(p.member("pluginId"))?;
            let preset = if p.member("preset").is_some() { string(p.member("preset"))? } else { "" };
            session.replace(n, path, plugin_id, preset).map_err(|e| match e {
                ReplaceError::Invalid(m) => invalid(&m),
                ReplaceError::Failed(m) => Failure::new(-32004, m),
            })?;
            Ok(format!(r#"{{"revision":{}}}"#, session.revision()))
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
        "graph.offMode" => {
            fields(p, &["node", "mode"])?;
            let mode = OffMode::named(string(p.member("mode"))?).ok_or_else(|| invalid("Invalid off mode"))?;
            let n = node(session, p.member("node"))?;
            session.set_node_off_mode(n, mode).map_err(|e| invalid(&e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "graph.enable" => {
            fields(p, &["node", "enabled"])?;
            let n = node(session, p.member("node"))?;
            session.set_node_enabled(n, boolean(p.member("enabled"))?).map_err(|e| invalid(&e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "wires.connect" | "wires.disconnect" | "wires.splice" | "wires.channels" | "wires.mix" | "wires.zones" => wires_edit(session, method, p),
        "wires.enable" => {
            fields(p, &["wire", "enabled"])?;
            let wire = integer(p.member("wire"), u32::MAX)?;
            session.set_wire_enabled(wire, boolean(p.member("enabled"))?).map_err(|e| Failure::new(-32003, &e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "parts.meters" | "wires.meters" => Ok(meters(session, method)),

        "parts.add" | "parts.remove" | "parts.insert" | "parts.removeNode" | "parts.move" | "parts.addSplit" | "parts.removeSplit" | "parts.output" | "parts.send"
        | "parts.level" | "parts.pan" | "parts.solo" | "parts.name" | "parts.input" | "parts.midiOut" | "parts.addLane" | "parts.removeLane" | "parts.lane" | "parts.group" | "parts.ungroup"
        | "parts.groupName" | "parts.groupKnob" | "parts.moveTo" | "parts.copyTo" | "parts.share" => {
            parts_edit(session, method, p)
        }
        "scenes.add" | "scenes.store" | "scenes.select" | "scenes.remove" | "scenes.name" | "scenes.scope" | "scenes.transition" | "scenes.tempo"
        | "scenes.untouched" => scenes::scenes(session, method, p),
        "master.set" => scenes::master_set(session, p),
        "controls.add" | "controls.remove" | "controls.name" | "controls.targets" | "controls.source" | "controls.set" | "controls.addMorph"
        | "controls.copyMorph" => {
            controls::controls(session, method, p)
        }
        "graph.map" | "graph.unmap" => controls::graph_map(session, p, method == "graph.map"),
        "harmony.get" => {
            fields(p, &[])?;
            let parts: Vec<String> = session
                .parts()
                .iter()
                .map(|part| format!(r#"{{"part":{},"key":{}}}"#, part.id, part.key.map_or_else(|| "null".to_owned(), |k| key_json(&k))))
                .collect();
            let scales: Vec<String> = PAD_SCALES.iter().map(|s| json::quote(s.0)).collect();
            Ok(format!(r#"{{"key":{},"parts":{},"scales":{}}}"#, key_json(&session.key()), join(&parts), join(&scales)))
        }
        "harmony.set" => {
            fields(p, &["part", "key"])?;
            let key = p.member("key");
            let refused = |e: String| Failure::new(-32003, &e);
            if p.member("part").is_none() {
                session.set_key(key_from(key)?).map_err(refused)?;
            } else {
                let part = integer(p.member("part"), u32::MAX)?;
                let key = if matches!(key, Some(Value::Null)) { None } else { Some(key_from(key)?) };
                session.set_part_key(part, key).map_err(refused)?;
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "graph.role" => {
            fields(p, &["node", "role"])?;
            let n = node(session, p.member("node"))?;
            let role = match p.member("role") {
                Some(Value::Null) => "",
                r => string(r)?,
            };
            session.set_node_role(n, role).map_err(|e| invalid(&e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "assignments.get"
        | "assignments.set"
        | "assignments.link"
        | "assignments.latch"
        | "assignments.reset"
        | "assignments.takeUp"
        | "assignments.controls" => assignments::assignments(session, method, p),
        "controllers.set" => assignments::controllers_set(session, p),
        "controllers.view" => controllers::view(session, p),
        "controllers.get" => {
            fields(p, &[])?;
            Ok(controllers::state(session))
        }
        "controllers.resetShift" => {
            fields(p, &[])?;
            session.reset_octave_transpose();
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "controllers.inputs" | "controllers.choose" | "controllers.ignore" => controllers::ports(session, method, p),
        // The system-wide scene select (issue #15): the control that selects scenes by value in every Performance. With
        // `control` it saves the choice (empty: none); without one it answers it.
        "controllers.sceneSelect" => {
            let set = p.member("control").is_some();
            fields(p, if set { &["control"] } else { &[] })?;
            if set {
                let control = string(p.member("control"))?;
                if !valid_scene_select(control) {
                    return Err(Failure::new(-32003, "scenes are selected by value: a physical control other than a button or footswitch, or none"));
                }
                session.set_scene_select(control).map_err(|_| Failure::new(-32603, "Internal error"))?;
            }
            Ok(format!(r#"{{{}"control":{}}}"#, if set { r#""accepted":true,"# } else { "" }, crate::json::quote(session.scene_select())))
        }
        // A Settings-level option (issue #471): keep the current tempo when switching Performances. With `keep` it saves
        // the choice; without one it answers it.
        "settings.keepTempo" => {
            if p.member("keep").is_some() {
                fields(p, &["keep"])?;
                session.set_keep_tempo(boolean(p.member("keep"))?).map_err(|_| Failure::new(-32603, "Internal error"))?;
                return Ok(format!(r#"{{"accepted":true,"keep":{}}}"#, session.keep_tempo()));
            }
            fields(p, &[])?;
            Ok(format!(r#"{{"keep":{}}}"#, session.keep_tempo()))
        }
        // The level of the computer's USB audio on its direct path (#436), 0 to 1. With `level` it saves it; without one it
        // answers it.
        "settings.usbLevel" => {
            if p.member("level").is_some() {
                fields(p, &["level"])?;
                session.set_usb_level(number(p.member("level"))?).map_err(|e| Failure::new(-32602, e))?;
                return Ok(format!(r#"{{"accepted":true,"level":{}}}"#, session.usb_level()));
            }
            fields(p, &[])?;
            Ok(format!(r#"{{"level":{}}}"#, session.usb_level()))
        }
        // What goes to a computer over USB (#435): the first of two graph output channels. With `channel` it saves it; without
        // one it answers it, the graph's output channels, and whether this device sends any.
        "settings.usbOutput" => {
            if p.member("channel").is_some() {
                fields(p, &["channel"])?;
                let channel = integer(p.member("channel"), u32::MAX)?;
                session.set_usb_output(channel).map_err(|e| Failure::new(-32602, e))?;
                return Ok(format!(r#"{{"accepted":true,"channel":{channel}}}"#));
            }
            fields(p, &[])?;
            Ok(format!(r#"{{"channel":{},"channels":{},"available":{}}}"#, session.usb_output(), session.output_channels(), session.usb_output_present()))
        }
        "input.get" => {
            fields(p, &[])?;
            let aftertouch = if session.poly_aftertouch() { "poly" } else { "channel" };
            Ok(format!(r#"{{"aftertouch":"{aftertouch}","controls":{}}}"#, session.input_controls()))
        }
        "input.set" => {
            fields(p, &["aftertouch", "controls"])?;
            if p.member("aftertouch").is_some() {
                let mode = string(p.member("aftertouch"))?;
                if mode != "channel" && mode != "poly" {
                    return Err(invalid("aftertouch is channel or poly"));
                }
                session.set_poly_aftertouch(mode == "poly");
            }
            if p.member("controls").is_some() {
                session.set_input_controls(boolean(p.member("controls"))?);
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "play.get" => {
            fields(p, &[])?;
            let play = session.play_view();
            let view = if play.view.is_empty() { "null".to_owned() } else { json::quote(&play.view) };
            let labels: Vec<String> = play.labels.iter().map(|(control, label)| format!("{}:{}", json::quote(control), json::quote(label))).collect();
            let pages: Vec<String> = play.pages.iter().map(|(node, page)| format!(r#"{{"node":{node},"page":{}}}"#, json::quote(page))).collect();
            Ok(format!(r#"{{"view":{view},"labels":{{{}}},"pages":[{}]}}"#, labels.join(","), pages.join(",")))
        }
        "play.set" => {
            fields(p, &["view", "control", "label", "pages"])?;
            if p.member("control").is_some() != p.member("label").is_some() {
                return Err(invalid("control and label go together"));
            }
            // The view is checked before the label is set: a refused request changes nothing.
            let view = match p.member("view") {
                None => None,
                Some(Value::Null) => Some(""),
                view => match string(view)? {
                    view @ ("mixer" | "controls" | "both") => Some(view),
                    _ => return Err(invalid("a Play view is mixer, controls or both")),
                },
            };
            let pages = match p.member("pages") {
                None => None,
                pages => Some(
                    array(pages, 16, 0)?
                        .iter()
                        .map(|e| {
                            fields(e, &["node", "page"])?;
                            Ok((node(session, e.member("node"))?, string(e.member("page"))?.to_owned()))
                        })
                        .collect::<Result<Vec<_>>>()?,
                ),
            };
            // Checked before anything is set: a refused request changes nothing.
            if let Some(pages) = &pages {
                session.check_play_pages(pages).map_err(|e| invalid(&e))?;
            }
            if p.member("control").is_some() {
                let (control, label) = (string(p.member("control"))?, string(p.member("label"))?);
                session.set_play_label(control, label).map_err(|e| invalid(&e))?;
            }
            if let Some(view) = view {
                session.set_play_view(view).map_err(|e| invalid(&e))?;
            }
            if let Some(pages) = pages {
                session.set_play_pages(pages).map_err(|e| invalid(&e))?;
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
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
        "pads.play" => {
            fields(p, &["pad", "on", "velocity", "channel"])?;
            let pad = integer(p.member("pad"), (PADS - 1) as u32)?;
            let on = boolean(p.member("on"))?;
            let velocity = if p.member("velocity").is_some() {
                number(p.member("velocity"))?
            } else if on {
                1.0
            } else {
                0.0
            };
            if !(0.0..=1.0).contains(&velocity) {
                return Err(invalid("velocity is 0..1"));
            }
            let channel = if p.member("channel").is_some() { integer(p.member("channel"), 15)? } else { 0 };
            if !session.pad(pad, on, velocity, channel as i32).map_err(|e| invalid(&e))? {
                return Err(Failure::new(-32005, "UI note queue full; emergency release scheduled"));
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "pads.pressure" => {
            fields(p, &["pad", "pressure"])?;
            let pressure = number(p.member("pressure"))?;
            if !(0.0..=1.0).contains(&pressure) {
                return Err(invalid("pressure is 0..1"));
            }
            let pad = integer(p.member("pad"), (PADS - 1) as u32)?;
            if !session.pad_pressure(pad, pressure).map_err(|e| invalid(&e))? {
                return Err(Failure::new(-32005, "UI note queue full; emergency release scheduled"));
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "panel.lamps" => panel_lamps(session, p),
        "params.gesture" => {
            fields(p, &["node", "param", "begin"])?;
            let n = node(session, p.member("node"))?;
            let id = parameter(session, n, p.member("param"))?;
            let begin = boolean(p.member("begin"))?;
            if !session.parameter_gesture(n, id, begin).map_err(|e| invalid(&e))? {
                return Err(Failure::new(-32005, "Pending parameter command store full"));
            }
            client.gestures.retain(|open| *open != (n, id));
            if begin {
                client.gestures.push((n, id));
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "params.list" => {
            fields(p, &["node"])?;
            let n = node(session, p.member("node"))?;
            let parameters = session.parameters(n).map_err(|e| invalid(&e))?;
            // The pages, tabs and value icons the plugin declares, each only where it does.
            let editor = session.graph().node(n).map(|x| x.host.descriptor(|d| d.editor.clone())).unwrap_or_default();
            let placed: BTreeMap<u32, String> = editor.params.iter().map(|(id, tab, icons)| (*id, placed_json(*tab, icons))).collect();
            let values: Vec<String> = parameters.iter().map(|v| param_json(v, placed.get(&v.id).map_or("", String::as_str))).collect();
            let tabs: Vec<String> = editor
                .tabs
                .iter()
                .map(|(id, parent, name)| format!(r#"{{"id":{id},"parent":{parent},"name":{}}}"#, json::quote(&name.to_string_lossy())))
                .collect();
            let tabs = if tabs.is_empty() { String::new() } else { format!(r#","uiTabs":{}"#, join(&tabs)) };
            Ok(format!(r#"{{"node":{n},"parameters":{}{tabs}}}"#, join(&values)))
        }
        "params.get" | "params.set" => params_values(session, p, method == "params.set"),
        "params.text" => {
            fields(p, &["node", "param", "value"])?;
            let n = node(session, p.member("node"))?;
            let id = parameter(session, n, p.member("param"))?;
            let text = session.parameter_text(n, id, number(p.member("value"))?).map_err(|e| invalid(&e))?;
            Ok(format!(r#"{{"text":{}}}"#, json::quote(&text)))
        }
        // RFC 0051: the numbers a plugin computes for its layout's widgets.
        "widgets.data" => {
            fields(p, &["node", "feeds"])?;
            let n = node(session, p.member("node"))?;
            let mut asked: Vec<(&str, Option<u32>)> = Vec::new();
            for f in array(p.member("feeds"), oscairn_clap_sys::OSCAIRN_WIDGET_DATA_MAX_FEEDS as usize, 1)? {
                fields(f, &["name", "revision"])?;
                let name = string(f.member("name"))?;
                if asked.iter().any(|a| a.0 == name) {
                    return Err(invalid("Duplicate feed"));
                }
                asked.push((name, f.member("revision").map(|v| integer(Some(v), u32::MAX)).transpose()?));
            }
            let mut out = Vec::new();
            for (name, known) in asked {
                let Some((revision, values)) = session.widget_feed(n, name, known) else { continue };
                let values = values.map(|v| format!(r#","values":{}"#, join(&v.iter().map(f32::to_string).collect::<Vec<_>>())));
                out.push(format!(r#"{{"name":{},"revision":{revision}{}}}"#, json::quote(name), values.unwrap_or_default()));
            }
            Ok(format!(r#"{{"feeds":{}}}"#, join(&out)))
        }
        // RFC 0048: a plugin's channels to and from its UI (oscairn.ui-channel).
        "ui.channels" => {
            fields(p, &["node"])?;
            let n = node(session, p.member("node"))?;
            let all: Vec<String> = session.ui_channels(n).iter().map(ui_channel_json).collect();
            Ok(format!(r#"{{"channels":{}}}"#, join(&all)))
        }
        "ui.read" => {
            fields(p, &["node", "channels"])?;
            let n = node(session, p.member("node"))?;
            let mut asked: Vec<&str> = Vec::new();
            for c in array(p.member("channels"), oscairn_clap_sys::OSCAIRN_UI_CHANNEL_MAX_CHANNELS as usize, 1)? {
                let name = string(Some(c))?;
                if asked.contains(&name) {
                    return Err(invalid("Duplicate channel"));
                }
                asked.push(name);
            }
            let mut out = Vec::new();
            for name in asked {
                let Some((floats, messages)) = session.ui_read(n, name) else { continue };
                let messages: Vec<String> = messages.iter().map(|m| ui_message_json(floats, m)).collect();
                out.push(format!(r#"{{"name":{},"messages":{}}}"#, json::quote(name), join(&messages)));
            }
            Ok(format!(r#"{{"channels":{}}}"#, join(&out)))
        }
        "ui.send" => {
            fields(p, &["node", "channel", "floats", "bytes"])?;
            let n = node(session, p.member("node"))?;
            let name = string(p.member("channel"))?;
            let limit = oscairn_clap_sys::OSCAIRN_UI_CHANNEL_MAX_SIZE as usize;
            let data: Vec<u8> = match (p.member("floats"), p.member("bytes")) {
                (Some(f), None) => array(Some(f), limit / 4, 0)?.iter().map(|v| number(Some(v)).map(|x| (x as f32).to_ne_bytes())).collect::<Result<Vec<_>>>()?.concat(),
                (None, Some(b)) => array(Some(b), limit, 0)?.iter().map(|v| integer(Some(v), 255).map(|x| x as u8)).collect::<Result<_>>()?,
                _ => return Err(invalid("Expected floats or bytes")),
            };
            session.ui_send(n, name, &data).map_err(|e| Failure::new(-32005, e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        // RFC 0048 step 7a: oscairn.performance, what the node's part is played, read-only (it has no way back).
        "ui.performance" => {
            fields(p, &["node", "inputs", "since"])?;
            let n = node(session, p.member("node"))?;
            let mut asked: Vec<&str> = Vec::new();
            for i in array(p.member("inputs"), oscairn_package::ui::INPUTS.len(), 1)? {
                let name = string(Some(i))?;
                if !oscairn_package::ui::INPUTS.contains(&name) || asked.contains(&name) {
                    return Err(invalid("Expected each of notes, pedals, wheels, controls, transport at most once"));
                }
                asked.push(name);
            }
            let since = p.member("since").map(|v| whole(Some(v)).and_then(|c| u64::try_from(c).map_err(|_| invalid("Integer outside permitted range")))).transpose()?;
            let live = session.ui_performance(n, since);
            let values = |range: std::ops::Range<usize>| {
                let moved: Vec<String> = range.filter_map(|i| Some(format!(r#"{}:{}"#, json::quote(crate::session::LIVE_VALUES.get(i)?), live.values.get(i).copied().flatten()?))).collect();
                format!("{{{}}}", moved.join(","))
            };
            let mut out = Vec::new();
            for kind in asked {
                out.push(match kind {
                    "notes" => {
                        let notes: Vec<String> = live
                            .notes
                            .iter()
                            .map(|n| {
                                let channel = n.channel.map_or("null".to_owned(), |c| c.to_string());
                                format!(r#"{{"key":{},"on":{},"velocity":{},"channel":{channel},"source":{}}}"#, n.key, n.on, n.velocity, n.source)
                            })
                            .collect();
                        let held: Vec<String> = live.held.iter().map(u8::to_string).collect();
                        format!(r#""cursor":{},"notes":{},"dropped":{},"held":{}"#, live.cursor, join(&notes), live.dropped, join(&held))
                    }
                    "wheels" => format!(r#""wheels":{}"#, values(0..2)),
                    "pedals" => format!(r#""pedals":{}"#, values(2..7)),
                    "controls" => {
                        let controls: Vec<String> = live.controls.iter().map(|(id, v)| format!(r#"{{"control":{id},"value":{}}}"#, encode(*v))).collect();
                        format!(r#""controls":{}"#, join(&controls))
                    }
                    _ => format!(r#""transport":{}"#, transport(session)),
                });
            }
            Ok(format!("{{{}}}", out.join(",")))
        }
        "performance.save" => {
            fields(p, &["directory"])?;
            let directory = string(p.member("directory"))?;
            session.no_set_aside_playing().and_then(|()| session.save_performance(directory)).map_err(|e| Failure::new(-32005, e))?;
            Ok(r#"{"saved":true}"#.to_owned())
        }
        "performance.load" => {
            fields(p, &["directory", "fresh"])?;
            let directory = string(p.member("directory"))?;
            let fresh = p.member("fresh").is_some() && boolean(p.member("fresh"))?;
            session.load_performance(directory, fresh).map_err(|e| Failure::new(-32005, e))?;
            Ok(r#"{"loaded":true}"#.to_owned())
        }
        "parts.saveSound" => {
            fields(p, &["part", "name", "new"])?;
            let part = integer(p.member("part"), u32::MAX)?;
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let as_new = p.member("new").is_some() && boolean(p.member("new"))?;
            let saved = session.save_part_as_sound(part, name, as_new).map_err(|e| Failure::new(-32005, e))?;
            let left = saved.left.iter().map(|f| json::quote(f)).collect::<Vec<_>>().join(",");
            Ok(format!(
                r#"{{"id":{},"revision":{},"left":[{left}]}}"#,
                json::quote(&saved.id),
                json::quote(&saved.revision)
            ))
        }
        "parts.loadSound" => {
            let one = |v: &Value| -> Result<(u32, String)> {
                fields(v, &["part", "id"])?;
                Ok((integer(v.member("part"), u32::MAX)?, string(v.member("id"))?.to_owned()))
            };
            let sounds = if p.member("sounds").is_some() {
                fields(p, &["sounds"])?;
                array(p.member("sounds"), MAX_SOUNDS, 1)?.iter().map(one).collect::<Result<Vec<_>>>()?
            } else {
                vec![one(p)?]
            };
            let sounds: Vec<(u32, &str)> = sounds.iter().map(|(part, id)| (*part, id.as_str())).collect();
            let flagged = session.load_sounds(&sounds).map_err(|e| Failure::new(-32005, e))?;
            let flagged = flagged.iter().map(|f| json::quote(f)).collect::<Vec<_>>().join(",");
            Ok(format!(r#"{{"accepted":true,"flagged":[{flagged}]}}"#))
        }
        "parts.fromSound" => {
            fields(p, &["id"])?;
            let id = string(p.member("id"))?;
            let part = session.part_from_sound(id).map_err(|e| Failure::new(-32005, e))?;
            Ok(format!(r#"{{"part":{part}}}"#))
        }
        "performance.new" => performance::new(session, p),
        "performance.reload" => {
            fields(p, &[])?;
            session.reload_performance().map_err(|e| Failure::new(-32005, e))?;
            Ok(r#"{"reloaded":true}"#.to_owned())
        }
        "performance.prepare" => performance::prepare(session, p),
        "performance.warmth" => performance::warmth(session, p),
        "performance.contents" => performance::contents(session, p),
        "performance.import" => performance::import(session, p),
        "performance.importBlock" => performance::import_block(session, p),
        "performance.reopen" => performance::reopen(session, p),
        "performance.export" => export::performance_export(session, p),
        "parts.exportSound" => export::part_export_sound(session, p),
        "audition.start" => audition::start(session, p),
        "audition.stop" => audition::stop(session, p),
        "audition.switch" => audition::switch(session, p),
        "audition.get" => audition::get(session, p),
        "library.save" => packages_read::library_save(session, p),
        "library.load" => packages_read::library_load(session, p),
        "library.export" => export::library_export(session, p),
        "library.exportLibrary" => export::library_export_library(session, p),
        "packages.installed" => packages_read::installed(session, p),
        "packages.removal" => packages_read::removal(session, p),
        "packages.preinstalled" => packages_read::preinstalled(session, p),
        "library.contents" => packages_uninstall::library_contents(session, p),
        "library.install" => packages_install::library_install(session, p),
        "library.uninstall" => packages_uninstall::library_uninstall(session, p),
        "packages.list" => packages_install::packages_list(session, p),
        "packages.findItem" => packages_install::packages_find_item(session, p),
        "packages.lookup" => packages_install::packages_lookup(session, p),
        "packages.install" => packages_install::packages_install(session, p),
        "packages.addPart" => packages_install::packages_add_part(session, p),
        "packages.job" => packages_install::packages_job(session, p),
        "packages.cancel" => packages_install::packages_cancel(session, p),
        "packages.removePart" => packages_uninstall::remove_part(session, p),
        "packages.uninstall" => packages_uninstall::uninstall(session, p),
        "plugins.list" => plugins::list(session, p),
        "plugins.addBuild" => plugins::add_or_remove(session, p, true),
        "plugins.remove" => plugins::add_or_remove(session, p, false),
        "plugins.keep" => plugins::keep(session, p),
        "plugins.removeUnused" => plugins::remove_unused(session, p),
        "plugins.compatibilityReport" => plugins::compatibility_report(session, p),
        "plugins.upgradeItems" => plugins::upgrade_items(session, p),
        // RFC 0021: the open Performance's info.
        "performance.info" | "performance.setInfo" => {
            if method == "performance.setInfo" {
                fields(p, &["name", "description", "tags", "color"])?;
                let mut info = crate::session::PerformanceInfo {
                    name: string(p.member("name"))?.to_owned(),
                    description: string(p.member("description"))?.to_owned(),
                    ..Default::default()
                };
                for t in array(p.member("tags"), 32, 0)? {
                    info.tags.push(string(Some(t))?.to_owned());
                }
                if p.member("color").is_some() {
                    info.color = string(p.member("color"))?.to_owned();
                }
                session.set_performance_info(&info).map_err(|e| Failure::new(-32005, e))?;
            } else {
                fields(p, &[])?;
            }
            let i = session.performance_info();
            let tags: Vec<String> = i.tags.iter().map(|t| json::quote(t)).collect();
            Ok(format!(
                r#"{{"id":{},"name":{},"description":{},"tags":{},"color":{},"unsaved":{}}}"#,
                json::quote(&i.id),
                json::quote(&i.name),
                json::quote(&i.description),
                join(&tags),
                json::quote(&i.color),
                i.unsaved
            ))
        }
        "state.info" => {
            fields(p, &["node"])?;
            let n = node(session, p.member("node"))?;
            let supported = session.supports_state(n).map_err(|e| invalid(&e))?;
            Ok(format!(r#"{{"supported":{supported}}}"#))
        }
        "state.save" => {
            fields(p, &["node", "directory"])?;
            let n = node(session, p.member("node"))?;
            let dir = string(p.member("directory"))?;
            session.save_state(n, dir).map_err(|f| {
                if f.kind == oscairn_clap_host::INVALID_ARGUMENT {
                    invalid(&f.message)
                } else {
                    Failure::new(-32005, f.message)
                }
            })?;
            Ok(r#"{"saved":true}"#.into())
        }
        "window.info" => {
            fields(p, &["node"])?;
            let n = node(session, p.member("node"))?;
            let available = session.has_window(n).map_err(|e| invalid(&e))?;
            // Its own UI (RFC 0048 step 3), as read back and checked again, never the file's text.
            let ui = session.plugin_ui(n).map_err(|e| invalid(&e))?;
            let module = ui.as_ref().is_some_and(|u| u.module(&oscairn_package::rules::platform()).is_some());
            let ui = ui.map_or_else(|| "null".to_owned(), |u| u.text());
            Ok(format!(r#"{{"available":{available},"ui":{ui},"uiModule":{module}}}"#))
        }
        "window.show" => {
            fields(p, &["node", "show", "title"])?;
            let n = node(session, p.member("node"))?;
            let show = boolean(p.member("show"))?;
            let title = if p.member("title").is_some() { string(p.member("title"))? } else { "" };
            session.show_window(n, show, title).map_err(|f| {
                if f.kind == oscairn_clap_host::INVALID_ARGUMENT {
                    invalid(&f.message)
                } else {
                    Failure::new(-32005, f.message)
                }
            })?;
            Ok(format!(r#"{{"shown":{show}}}"#))
        }
        "presets.list" => {
            fields(p, &["node"])?;
            let n = node(session, p.member("node"))?;
            let values: Vec<String> = session
                .presets(n)
                .map_err(|f| if f.kind == oscairn_clap_host::INVALID_ARGUMENT { invalid(&f.message) } else { Failure::new(-32005, f.message) })?
                .into_iter()
                .map(|(uri, name)| format!(r#"{{"uri":{},"name":{}}}"#, json::quote(&uri), json::quote(&name)))
                .collect();
            Ok(format!(r#"{{"presets":{}}}"#, join(&values)))
        }
        #[cfg(feature = "lv2")]
        "properties.list" | "properties.get" | "properties.request" | "properties.set" => properties::answer(method, p, session),
        // Without LV2 no plugin has properties.
        #[cfg(not(feature = "lv2"))]
        "properties.list" => {
            fields(p, &["node"])?;
            let _ = node(session, p.member("node"))?;
            Ok(r#"{"properties":[]}"#.into())
        }
        #[cfg(not(feature = "lv2"))]
        "properties.get" | "properties.request" | "properties.set" => {
            if method == "properties.set" {
                fields(p, &["node", "uri", "value"])?;
            } else {
                fields(p, &["node", "uri"])?;
            }
            let _ = node(session, p.member("node"))?;
            let _ = string(p.member("uri"))?;
            Err(invalid("Unknown property URI"))
        }
        "sounds.get" => {
            fields(p, &["node"])?;
            let n = node(session, p.member("node"))?;
            let s = session.sounds(n).map_err(|e| invalid(&e))?;
            let contexts: Vec<String> = s
                .contexts
                .iter()
                .map(|v| {
                    format!(
                        r#"{{"id":{},"name":{},"selectedChannels":{},"activeVoices":{},"idle":{}}}"#,
                        v.id,
                        json::quote(&v.name),
                        v.selected_channels,
                        v.active_voices,
                        v.idle
                    )
                })
                .collect();
            Ok(format!(r#"{{"capacity":{},"mode":{},"contexts":{}}}"#, s.capacity, json::quote(&s.mode), join(&contexts)))
        }
        "sounds.prepare" => {
            fields(p, &["node", "name", "parameters", "state", "preset", "sfz", "library", "directory"])?;
            let n = node(session, p.member("node"))?;
            let name = string(p.member("name"))?;
            let optional = |k: &str| -> Result<&str> { p.member(k).map_or(Ok(""), |v| string(Some(v))) };
            let (state, preset, sfz, library, directory) =
                (optional("state")?, optional("preset")?, optional("sfz")?, optional("library")?, optional("directory")?);
            let mut patch = Vec::new();
            if p.member("parameters").is_some() {
                for v in array(p.member("parameters"), 128, 0)? {
                    fields(v, &["id", "value"])?;
                    patch.push((integer(v.member("id"), u32::MAX)?, number(v.member("value"))?));
                }
            }
            let id = session.prepare_sound(n, name, &patch, state, preset, sfz, library, directory).map_err(|f| {
                if f.kind == oscairn_clap_host::INVALID_ARGUMENT {
                    invalid(&f.message)
                } else {
                    Failure::new(-32005, f.message)
                }
            })?;
            Ok(format!(r#"{{"context":{id}}}"#))
        }
        "sounds.select" | "sounds.discard" => {
            if method == "sounds.select" {
                fields(p, &["node", "context", "channel"])?;
            } else {
                fields(p, &["node", "context", "cutTail"])?;
            }
            let n = node(session, p.member("node"))?;
            let id = integer(p.member("context"), u32::MAX)?;
            let channel = if p.member("channel").is_some() { number(p.member("channel"))? } else { -1.0 };
            if !(-1.0..=15.0).contains(&channel) || channel.floor() != channel {
                return Err(invalid("Invalid sound channel"));
            }
            let ok = if method == "sounds.select" {
                session.select_sound(n, id, channel as i16)
            } else {
                let cut_tail = p.member("cutTail").is_some() && boolean(p.member("cutTail"))?;
                session.discard_sound(n, id, cut_tail)
            }
            .map_err(|f| if f.kind == oscairn_clap_host::INVALID_ARGUMENT { invalid(&f.message) } else { Failure::new(-32005, f.message) })?;
            if !ok {
                return Err(Failure::new(-32005, "Context unknown, busy, or selection queue full"));
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "capture.policy"
        | "capture.buffer"
        | "record.start"
        | "record.retro"
        | "record.stop"
        | "record.get"
        | "record.takes"
        | "record.delete"
        | "record.rename"
        | "record.play"
        | "record.storage"
        | "record.export"
        | "record.exportJob"
        | "record.exportCancel" => recording::recording(session, method, p),
        "trust.list" => trust::trust_list(session, p),
        "trust.set" | "trust.remove" => trust::trust_mutate(session, method, p),
        "keys.list" | "keys.make" => trust::keys(session, method, p),
        "setlists.get" => trust::setlists_get(session, p),
        "setlists.save" => trust::setlists_save(session, p),
        "library.types" | "library.libraries" | "library.folders" | "library.addFolder" | "library.removeFolder" | "library.rescan" | "library.query"
        | "library.favorite" | "library.tag" | "library.edit" | "library.copy" | "library.delete" => library::handle(session, method, p),
        "versions.plan" | "versions.move" | "versions.job" | "versions.moves" | "versions.undo" | "versions.forget" | "parts.useVersion" => {
            versions::dispatch(session, method, p)
        }
        "assets.register" | "assets.import" | "assets.libraries" | "assets.uninstall" | "assets.collect" | "assets.items" | "assets.chosen" | "assets.choose" => {
            assets::dispatch(session, method, p)
        }
        "packages.repositories" => repositories::repositories(session, p),
        "packages.addRepository" | "packages.removeRepository" | "packages.enableRepository" | "packages.setDeviceRepositories" => {
            repositories::mutate(session, method, p)
        }
        "budget.set" | "budget.forget" | "budget.estimate" | "memory.alwaysAvailable" | "memory.launch" | "memory.reserve" | "memory.unreserve"
        | "memory.lock" | "memory.unlock" | "memory.letGo" | "memory.shell" | "memory.closed" | "memory.state" | "memory.release" => {
            let app = client.app.clone();
            let out = budget::call(session, &app, method, p)?;
            if method == "memory.launch" && out.contains(r#""admitted":true"#) {
                if let Some(Value::String(named)) = p.member("app") {
                    client.set_launched(named, true);
                }
            } else if method == "memory.closed" {
                if let Some(Value::String(named)) = p.member("app") {
                    client.set_launched(named, false);
                }
            }
            Ok(out)
        }
        "ports.list" => {
            fields(p, &[])?;
            Ok(ports_list_json(session))
        }
        "engine.attach" | "engine.release" | "engine.timing" | "apps.started" | "apps.failed" | "apps.removeData" | "apps.front" | "apps.connect"
        | "apps.request" | "apps.answer" | "apps.pong" | "apps.registerSource" | "apps.registerAudio" | "apps.unregisterAudio" | "apps.setAudio" => {
            apps::call(session, client, relay, method, p)
        }
        _ => Err(Failure::new(-32601, "Method not found")),
    }
}

/// parts.loadSound's `sounds`: the parts one request changes at most.
const MAX_SOUNDS: usize = 32;
/// The topics a client may subscribe to (some answered by sections still to come).
const TOPICS: [&str; 7] = ["params.changed", "transport", "graph.changed", "status", "record", "controllers", "controls.changed"];

/// keyJson: a key's root, its scale's pitch classes, and the scale's name when it has one.
fn key_json(k: &MusicalKey) -> String {
    let steps: Vec<u8> = (0..12u8).filter(|i| k.scale >> i & 1 != 0).collect();
    let text: Vec<String> = steps.iter().map(u8::to_string).collect();
    let name = PAD_SCALES.iter().find(|s| s.1 == steps.as_slice()).map_or_else(|| "null".to_owned(), |s| json::quote(s.0));
    format!(r#"{{"root":{},"scale":{},"name":{name}}}"#, k.root, join(&text))
}
/// keyFrom: a scale is a name from padScales, or pitch classes above the root (0 included).
fn key_from(v: Option<&Value>) -> Result<MusicalKey> {
    let v = v.ok_or_else(|| invalid("Expected named parameters"))?;
    fields(v, &["root", "scale"])?;
    let mut k = MusicalKey { root: integer(v.member("root"), 11)? as u8, scale: 0 };
    match v.member("scale") {
        Some(Value::String(name)) => {
            let found = PAD_SCALES.iter().find(|s| s.0 == name).ok_or_else(|| invalid("Unknown scale"))?;
            for &i in found.1 {
                k.scale |= 1 << i;
            }
        }
        scale => {
            for s in array(scale, 12, 0)? {
                k.scale |= 1 << integer(Some(s), 11)?;
            }
        }
    }
    if !k.valid() {
        return Err(invalid("A scale holds its root, 0"));
    }
    Ok(k)
}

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

/// oscairn.ui's widgets and view fields by name (control.h's widgetName, fieldName); roles are the Session's (role_name).
fn widget_name(widget: u32) -> &'static str {
    ["auto", "slider", "knob", "buttons", "switch", "list", "range"].get(widget as usize).copied().unwrap_or("auto")
}
pub fn field_name(field: u32) -> String {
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
        96..=102 => at(&FM, 96),
        _ => String::new(),
    }
}
const WIDGET_RANGE: u32 = 6;

/// The declared page or tab a parameter is on and its values' icons, as params.list ends the parameter with them.
fn placed_json(tab: u32, icons: &[u8]) -> String {
    let on = if tab == 0 { String::new() } else { format!(r#","uiTab":{tab}"#) };
    let icons: Vec<String> = icons.iter().map(u8::to_string).collect();
    if icons.is_empty() { on } else { format!(r#"{on},"valueIcons":{}"#, join(&icons)) }
}

/// A parameter as params.list writes it: its rich view's fields, a time field's seconds and an algorithm's routings too,
/// then what its plugin declares of its place and icons (`placed_json`).
fn param_json(v: &crate::session::ParamInfo, placed: &str) -> String {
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
        r#"{{"id":{},"name":{},"minimum":{},"maximum":{},"defaultValue":{},"stepped":{},"flags":{},"module":{},"widget":{},"priority":{},"group":{}{}{}{view}{placed}}}"#,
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
// shortcut: no shared nodes yet: that is empty, as a Session without that section has it.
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
    // The last Performance's plugins ringing out are not part of this one (RFC 0021), nor are ring-out ports' routes.
    let gone = |n: u32| session.leaving().contains(&n);
    let mut nodes = Vec::new();
    for (id, n) in graph.nodes().filter(|(id, _)| !gone(*id)) {
        let h = &n.host;
        let (plugin_id, path, name, version, lanes) = h.descriptor(|d| {
            let lanes: Vec<String> =
                d.lanes.iter().map(|(lane, name)| format!(r#"{{"lane":{lane},"name":{}}}"#, json::quote(&name.to_string_lossy()))).collect();
            let text = |s: &std::ffi::CString| s.to_string_lossy().into_owned();
            (text(&d.id), text(&d.path), text(&d.name), text(&d.version), join(&lanes))
        });
        let shared = session.shared_info(id).map_or_else(
            || "null".to_owned(),
            |(engine, channel, bus)| format!(r#"{{"engine":{engine},"channel":{channel},"bus":{bus}}}"#),
        );
        nodes.push(format!(
            r#"{{"id":{id},"name":{},"plugin":{{"id":{},"path":{},"name":{},"version":{},"lanes":{lanes}}},"audioInputs":{},"audioOutputs":{},"noteInputs":{},"noteOutputs":{},"enabled":{},"ringing":{},"role":{},"offMode":{},"shared":{},"parameterRevision":{}}}"#,
            json::quote(session.node_name(id).unwrap_or_default()),
            json::quote(&plugin_id),
            json::quote(&path),
            json::quote(&name),
            json::quote(&version),
            h.ports(true, ports),
            h.ports(false, ports),
            h.note_input_ports(),
            h.note_output_ports(),
            session.enabled(id),
            session.ringing(id),
            session.node_role(id).map_or_else(|| "null".to_owned(), json::quote),
            json::quote(session.off_mode(id).name()),
            shared,
            revisions.get(&id).copied().unwrap_or(0),
        ));
    }
    let draining = graph.draining();
    let mut connections: Vec<String> = graph
        .note_connections()
        .iter()
        .filter(|(from, to)| !gone(*from) && !gone(*to))
        .map(|&(from, to)| format!(r#"{{"kind":"notes","from":{from},"to":{to},"draining":{}}}"#, draining.contains(&(from, to))))
        .collect();
    for r in graph.audio_routes().iter().filter(|r| r.from.1 != 0xFFFF_FFFE && !gone(r.from.0) && !gone(r.to.0)) {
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
    let output_ports = graph.output_ports();
    let wires: Vec<String> = session.wires().iter().map(|w| wire_json(w, output_ports)).collect();
    let port = |p: &oscairn_engine_core::graph::Port, name: Option<&str>| format!(r#"{{"id":{},"name":{},"channels":{},"flags":0}}"#, p.id, json::quote(name.unwrap_or_default()), p.channels);
    let inputs: Vec<String> = graph.input_ports().iter().map(|p| port(p, session.input_port_name(p.id))).collect();
    let mirrors = session.output_mirrors();
    let outputs: Vec<String> = output_ports
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let mirror_main = idx > 0 && idx < 64 && ((mirrors >> idx) & 1 != 0);
            format!(
                r#"{{"id":{},"name":{},"channels":{},"flags":0,"mirrorMain":{mirror_main}}}"#,
                p.id,
                json::quote(session.output_port_name(p.id).unwrap_or_default()),
                p.channels
            )
        })
        .collect();
    let usb_output = format!(r#"{{"channel":{},"present":{}}}"#, session.usb_output(), session.usb_output_present());
    let mappings: Vec<String> =
        graph.mappings().iter().map(|m| format!(r#"{{"from":{},"lane":{},"to":{},"param":{}}}"#, m.source, m.lane, m.target, m.param)).collect();
    format!(
        r#"{{"revision":{},"staged":{},"input":{},"output":{},"audioInputs":{},"audioOutputs":{},"usbOutput":{usb_output},"nodes":{},"connections":{},"mappings":{},"parts":{},"wires":{}{}}}"#,
        session.revision(),
        session.staged(),
        crate::session::GRAPH_INPUT,
        crate::session::GRAPH_OUTPUT,
        join(&inputs),
        join(&outputs),
        join(&nodes),
        join(&connections),
        join(&mappings),
        join(&session.parts().iter().map(part_json).collect::<Vec<_>>()),
        join(&wires),
        scenes::scenes_json(session)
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
fn wire_json(w: &crate::session::Wire, output_ports: &[oscairn_engine_core::graph::Port]) -> String {
    use crate::session::{WireKind, WireOwner};
    let kind = if w.kind == WireKind::Audio { "audio" } else { "notes" };
    let owner = if w.owner == WireOwner::Part { format!(r#""part","part":{}"#, w.part) } else { r#""user""#.to_owned() };
    let faders: Vec<String> = if w.live { w.faders.iter().map(u32::to_string).collect() } else { Vec::new() };
    let unavailable = if w.kind == WireKind::Audio && w.to == crate::session::GRAPH_OUTPUT && !output_ports.iter().any(|p| p.id == w.to_port) {
        r#","unavailableOutput":true"#
    } else {
        ""
    };
    format!(
        r#"{{"id":{},"kind":"{kind}","owner":{owner},"from":{},"to":{},"fromPort":{},"toPort":{},"channels":{},"level":{},"pan":{},"mute":{},"solo":{},"zones":{},"send":{},"split":{},"lane":{},"fader":{},"connected":{},"enabled":{},"faders":{},"fixed":{},"fixedMute":{},"share":{}{unavailable}}}"#,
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
                r#"{{"keys":[{},{}],"velocities":[{},{}],"channels":{},"transpose":{},"curve":{},"fixedVelocity":{}{}}}"#,
                z.low_key,
                z.high_key,
                encode(z.low_velocity),
                encode(z.high_velocity),
                z.channels,
                z.transpose,
                encode(z.curve),
                encode(z.fixed_velocity),
                nonzero("ports", z.ports.into())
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
pub(crate) fn zones_from(v: Option<&Value>) -> Result<Vec<NoteZone>> {
    let Some(Value::Array(items)) = v else { return Err(invalid("zones is an array")) };
    let mut zones = Vec::new();
    for e in items {
        if zones.len() == 8 {
            return Err(invalid("At most eight zones"));
        }
        fields(e, &["keys", "velocities", "channels", "transpose", "curve", "fixedVelocity", "ports"])?;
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
        if e.member("ports").is_some() {
            z.ports = integer(e.member("ports"), 0xFFFF)? as u16;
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
pub(crate) fn input_from(v: &Value) -> Result<PartInput> {
    fields(v, &["kind", "port", "zones", "devices", "maxNotes", "reserve", "priority", "receive", "part"])?;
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
    if v.member("part").is_some() {
        input.part = integer(v.member("part"), u32::MAX)?;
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
/// chainJson: node keys and {"split":id} entries.
fn chain_json(chain: &[u32]) -> String {
    join(&chain.iter().map(|&n| if n & SPLIT_MARK != 0 { format!(r#"{{"split":{}}}"#, n & !SPLIT_MARK) } else { n.to_string() }).collect::<Vec<_>>())
}
/// splitsJson: a part's splits as graph.get writes them.
fn splits_json(splits: &[crate::session::Split]) -> String {
    join(
        &splits
            .iter()
            .map(|s| {
                let lanes = join(
                    &s.lanes
                        .iter()
                        .map(|l| {
                            format!(
                                r#"{{"chain":{},"zones":{},"level":{},"pan":{},"mute":{},"solo":{},"port":{}}}"#,
                                chain_json(&l.chain),
                                zones_json(&l.zones),
                                encode(l.level),
                                encode(l.pan),
                                l.mute,
                                l.solo,
                                l.port
                            )
                        })
                        .collect::<Vec<_>>(),
                );
                format!(
                    r#"{{"id":{},"kind":"{}","splitter":{},"joiner":{},"lanes":{}}}"#,
                    s.id,
                    s.kind.name(),
                    s.splitter,
                    s.joiner,
                    lanes
                )
            })
            .collect::<Vec<_>>(),
    )
}
/// A part's groups as a member of their own, only when it has any.
fn groups_json(groups: &[crate::session::Group]) -> String {
    if groups.is_empty() {
        return String::new();
    }
    let ids = |list: &[u32]| join(&list.iter().map(u32::to_string).collect::<Vec<_>>());
    let list: Vec<String> = groups
        .iter()
        .map(|g| format!(r#"{{"id":{},"name":{},"entries":{},"knobs":{}}}"#, g.id, json::quote(&g.name), chain_json(&g.entries), ids(&g.knobs)))
        .collect();
    format!(r#","groups":{}"#, join(&list))
}
/// partJson: a part as graph.get writes it.
fn part_json(p: &Part) -> String {
    let kind = match p.input.kind {
        InputKind::Notes => "notes",
        InputKind::Audio => "audio",
        InputKind::Bus => "bus",
        InputKind::None => "none",
    };
    let i = &p.input;
    let sends = join(&p.sends.iter().map(|s| format!(r#"{{"bus":{},"level":{}}}"#, s.bus, encode(s.level))).collect::<Vec<_>>());
    let midi_devices = devices_json(&p.midi_out.devices);
    let from = if p.from.sound.is_empty() {
        "null".to_owned()
    } else {
        format!(
            r#"{{"sound":{},"revision":{},"name":{},"modified":{}}}"#,
            json::quote(&p.from.sound),
            json::quote(&p.from.revision),
            json::quote(&p.from.name),
            p.from.modified
        )
    };
    format!(
        r#"{{"id":{},"name":{},"input":{{"kind":"{kind}","port":{},"zones":{},"devices":{},"maxNotes":{},"reserve":{},"priority":{},"receive":{}{}}},"chain":{},"splits":{}{},"output":{},"level":{},"pan":{},"mute":{},"solo":{},"bus":{},"sends":{},"midiOut":{{"devices":{},"channel":{}}},"key":{},"from":{}}}"#,
        p.id,
        json::quote(&p.name),
        i.port,
        zones_json(&i.zones),
        devices_json(&i.devices),
        i.max_notes,
        i.reserve,
        i.priority,
        pedals_json(i.pedals, i.functions),
        nonzero("part", i.part),
        chain_json(&p.chain),
        splits_json(&p.splits),
        groups_json(&p.groups),
        p.output,
        encode(p.level),
        encode(p.pan),
        p.mute,
        p.solo,
        p.bus,
        sends,
        midi_devices,
        p.midi_out.channel,
        p.key.map_or_else(|| "null".to_owned(), |k| key_json(&k)),
        from
    )
}
/// placeFrom: the split a chain edit applies in (0: the part's own chain).
fn place(p: &Value) -> Result<crate::session::ChainPlace> {
    let mut place = crate::session::ChainPlace::default();
    if p.member("split").is_some() {
        place.split = integer(p.member("split"), u32::MAX)?;
    }
    if p.member("lane").is_some() {
        place.lane = integer(p.member("lane"), u32::MAX)?;
    }
    Ok(place)
}
/// What parts.moveTo, parts.copyTo and parts.share act on: one of the part's plugins, or one of its groups.
fn boxes(session: &Session, p: &Value) -> Result<Boxes> {
    match (p.member("node"), p.member("group")) {
        (Some(_), None) => Ok(Boxes::Node(node(session, p.member("node"))?)),
        (None, Some(_)) => Ok(Boxes::Group(integer(p.member("group"), u32::MAX)?)),
        _ => Err(invalid("Name a node or a group, not both")),
    }
}
/// A list of parts, at most as many as a Performance holds.
fn some<'a>(v: Option<&'a Value>, error: &str) -> Result<&'a [Value]> {
    match v {
        Some(Value::Array(items)) if items.len() <= 256 => Ok(items),
        _ => Err(invalid(error)),
    }
}
fn meters(session: &Session, method: &str) -> String {
    let mut out = Vec::new();
    if method == "parts.meters" {
        for m in session.part_meters() {
            let channels = m.channels.iter().map(|v| encode(*v)).collect::<Vec<_>>().join(",");
            out.push(format!(r#"{{"part":{},"peak":{},"channels":[{}],"stolen":{},"hardChokes":{}}}"#, m.part, encode(m.peak), channels, m.stolen, m.hard_chokes));
        }
        let master = if let Some(m) = session.master_meter() {
            let channels = m.channels.iter().map(|v| encode(*v)).collect::<Vec<_>>().join(",");
            format!(r#","master":{{"peak":{},"channels":[{}]}}"#, encode(m.peak), channels)
        } else {
            String::new()
        };
        format!(r#"{{"meters":[{}]{}}}"#, out.join(","), master)
    } else {
        for m in session.wire_meters() {
            let channels = m.channels.iter().map(|v| encode(*v)).collect::<Vec<_>>().join(",");
            out.push(format!(r#"{{"wire":{},"peak":{},"channels":[{}]}}"#, m.wire, encode(m.peak), channels));
        }
        format!(r#"{{"meters":[{}]}}"#, out.join(","))
    }
}

fn parse_channels(pairs: &Value) -> Result<Vec<(u32, u32)>> {
    let Value::Array(items) = pairs else { return Err(invalid("channels is an array of [from, to] pairs")) };
    if items.len() > oscairn_engine_core::graph::MAX_AUDIO_CHANNELS as usize {
        return Err(invalid("Too many channel pairs"));
    }
    let mut channels = Vec::with_capacity(items.len());
    let maximum = oscairn_engine_core::graph::MAX_AUDIO_CHANNELS - 1;
    for item in items {
        let Value::Array(pair) = item else { return Err(invalid("channels is an array of [from, to] pairs")) };
        if pair.len() != 2 {
            return Err(invalid("channels is an array of [from, to] pairs"));
        }
        channels.push((integer(pair.first(), maximum)?, integer(pair.get(1), maximum)?));
    }
    Ok(channels)
}

/// wires.connect, wires.disconnect, wires.splice, wires.channels, wires.mix and wires.zones; the Session's refusals answer -32003.
fn wires_edit(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    let refused = |e: String| Failure::new(-32003, e);
    match method {
        "wires.connect" => {
            fields(p, &["kind", "from", "to", "fromPort", "toPort", "channels", "level", "pan", "zones"])?;
            let kind = string(p.member("kind"))?;
            if kind != "audio" && kind != "notes" {
                return Err(invalid("Unknown wire kind"));
            }
            let mut w = crate::session::Wire { kind: if kind == "audio" { crate::session::WireKind::Audio } else { crate::session::WireKind::Notes }, ..Default::default() };
            w.from = lookup(session, p.member("from"), true)?;
            w.to = lookup(session, p.member("to"), true)?;
            if w.kind == crate::session::WireKind::Audio {
                w.from_port = integer(p.member("fromPort"), u32::MAX)?;
                w.to_port = integer(p.member("toPort"), u32::MAX)?;
            } else if p.member("fromPort").is_some() || p.member("toPort").is_some() || p.member("channels").is_some() {
                return Err(invalid("Note wires have no ports or channels"));
            }
            if let Some(pairs) = p.member("channels") {
                w.channels = parse_channels(pairs)?;
            }
            if p.member("zones").is_some() {
                if w.kind != crate::session::WireKind::Notes {
                    return Err(invalid("Only note wires have zones"));
                }
                w.zones = zones_from(p.member("zones"))?;
            }
            if p.member("level").is_some() {
                w.level = number(p.member("level"))?;
            }
            if p.member("pan").is_some() {
                w.pan = number(p.member("pan"))?;
            }
            let id = session.connect_ports(w).map_err(refused)?;
            return Ok(format!(r#"{{"wire":{id}}}"#));
        }
        "wires.disconnect" => {
            fields(p, &["wire"])?;
            session.disconnect_wire(integer(p.member("wire"), u32::MAX)?).map_err(refused)?;
        }
        "wires.splice" => {
            fields(p, &["wire", "node"])?;
            let wire = integer(p.member("wire"), u32::MAX)?;
            let n = node(session, p.member("node"))?;
            let (into, out) = session.splice_wire(wire, n).map_err(refused)?;
            return Ok(format!(r#"{{"wires":[{into},{out}]}}"#));
        }
        "wires.channels" => {
            fields(p, &["wire", "channels"])?;
            let wire = integer(p.member("wire"), u32::MAX)?;
            let channels = parse_channels(p.member("channels").ok_or_else(|| invalid("channels is an array of [from, to] pairs"))?)?;
            session.set_wire_channels(wire, channels).map_err(refused)?;
        }
        "wires.mix" => {
            fields(p, &["wire", "level", "pan", "mute", "solo"])?;
            session
                .set_mix(
                    integer(p.member("wire"), u32::MAX)?,
                    number(p.member("level"))?,
                    number(p.member("pan"))?,
                    boolean(p.member("mute"))?,
                    boolean(p.member("solo"))?,
                )
                .map_err(refused)?;
        }
        "wires.zones" => {
            fields(p, &["wire", "zones"])?;
            session.set_zones(integer(p.member("wire"), u32::MAX)?, zones_from(p.member("zones"))?).map_err(refused)?;
        }
        _ => return Err(Failure::new(-32601, "Method not found")),
    }
    Ok(r#"{"accepted":true}"#.to_owned())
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
            fields(p, &["part", "from", "to", "count", "split", "lane"])?;
            let (part, from, to) = (integer(p.member("part"), u32::MAX)?, integer(p.member("from"), u32::MAX)?, integer(p.member("to"), u32::MAX)?);
            let split = place(p)?;
            let count = if p.member("count").is_some() { integer(p.member("count"), u32::MAX)? } else { 1 };
            session.move_part_node(part, from, to, count, split).map_err(refused)?;
        }
        "parts.output" => {
            fields(p, &["part", "bus", "port"])?;
            let bus = if p.member("bus").is_some() { integer(p.member("bus"), u32::MAX)? } else { 0 };
            if bus != 0 && p.member("port").is_some() {
                return Err(invalid("A part plays through a bus or to a port, not both"));
            }
            let port = if p.member("port").is_some() { Some(integer(p.member("port"), u32::MAX)?) } else { None };
            session.set_part_output(integer(p.member("part"), u32::MAX)?, bus, port).map_err(refused)?;
        }
        "parts.send" => {
            fields(p, &["part", "bus", "level"])?;
            let level = if p.member("level").is_some() { Some(number(p.member("level"))?) } else { None };
            session
                .set_send(integer(p.member("part"), u32::MAX)?, integer(p.member("bus"), u32::MAX)?, level)
                .map_err(refused)?;
        }
        "parts.level" => {
            fields(p, &["part", "level", "mute"])?;
            session
                .set_part_level(integer(p.member("part"), u32::MAX)?, number(p.member("level"))?, boolean(p.member("mute"))?)
                .map_err(refused)?;
        }
        "parts.pan" => {
            fields(p, &["part", "pan"])?;
            session.set_part_pan(integer(p.member("part"), u32::MAX)?, number(p.member("pan"))?).map_err(refused)?;
        }
        "parts.solo" => {
            fields(p, &["part", "solo"])?;
            session.set_part_solo(integer(p.member("part"), u32::MAX)?, boolean(p.member("solo"))?).map_err(refused)?;
        }
        "parts.name" => {
            fields(p, &["part", "name"])?;
            session.set_part_name(integer(p.member("part"), u32::MAX)?, string(p.member("name"))?).map_err(refused)?;
        }
        "parts.input" => {
            fields(p, &["part", "input"])?;
            let input = input_from(p.member("input").ok_or_else(|| invalid("Expected named parameters"))?)?;
            session.set_part_input(integer(p.member("part"), u32::MAX)?, input).map_err(refused)?;
        }
        "parts.midiOut" => {
            fields(p, &["part", "midiOut"])?;
            let out = p.member("midiOut").ok_or_else(|| invalid("Expected named parameters"))?;
            fields(out, &["devices", "channel"])?;
            let mut midi_out = PartMidiOut::default();
            if out.member("devices").is_some() {
                midi_out.devices = devices_from(out.member("devices"))?;
            }
            if out.member("channel").is_some() {
                midi_out.channel = integer(out.member("channel"), 16)? as u8;
            }
            session.set_part_midi_out(integer(p.member("part"), u32::MAX)?, midi_out).map_err(refused)?;
        }
        "parts.addSplit" => {
            fields(p, &["part", "index", "split", "lane", "kind", "splitter", "joiner"])?;
            let kind = match p.member("kind") {
                Some(v) => {
                    let name = string(Some(v))?;
                    SplitKind::named(name).ok_or_else(|| Failure::new(-32602, "kind is copy, leftRight, midSide, bands or ports"))?
                }
                None => SplitKind::Copy,
            };
            let splitter = if p.member("splitter").is_some() { node(session, p.member("splitter"))? } else { 0 };
            let joiner = if p.member("joiner").is_some() { node(session, p.member("joiner"))? } else { 0 };
            let split = session
                .add_split(integer(p.member("part"), u32::MAX)?, integer(p.member("index"), u32::MAX)?, place(p)?, kind, splitter, joiner)
                .map_err(refused)?;
            return Ok(format!(r#"{{"split":{split}}}"#));
        }
        "parts.group" => {
            fields(p, &["part", "split", "lane", "from", "to", "name"])?;
            let (part, from, to) = (integer(p.member("part"), u32::MAX)?, integer(p.member("from"), u32::MAX)?, integer(p.member("to"), u32::MAX)?);
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let id = session.add_group(part, place(p)?, from, to, name).map_err(refused)?;
            return Ok(format!(r#"{{"group":{id}}}"#));
        }
        "parts.ungroup" => {
            fields(p, &["part", "group"])?;
            session.remove_group(integer(p.member("part"), u32::MAX)?, integer(p.member("group"), u32::MAX)?).map_err(refused)?;
        }
        "parts.groupName" => {
            fields(p, &["part", "group", "name"])?;
            session
                .set_group_name(integer(p.member("part"), u32::MAX)?, integer(p.member("group"), u32::MAX)?, string(p.member("name"))?)
                .map_err(refused)?;
        }
        "parts.groupKnob" => {
            fields(p, &["part", "group", "node", "param", "name"])?;
            let (part, group) = (integer(p.member("part"), u32::MAX)?, integer(p.member("group"), u32::MAX)?);
            let (n, param) = (node(session, p.member("node"))?, integer(p.member("param"), u32::MAX)?);
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let id = session.add_group_knob(part, group, n, param, name).map_err(refused)?;
            return Ok(format!(r#"{{"control":{id}}}"#));
        }
        "parts.moveTo" => {
            fields(p, &["part", "node", "group", "to"])?;
            let (part, what) = (integer(p.member("part"), u32::MAX)?, boxes(session, p)?);
            session.move_boxes(part, what, integer(p.member("to"), u32::MAX)?).map_err(refused)?;
        }
        "parts.copyTo" => {
            fields(p, &["part", "node", "group", "to"])?;
            let (part, what) = (integer(p.member("part"), u32::MAX)?, boxes(session, p)?);
            let to = some(p.member("to"), "to is an array of at most 256 parts")?.iter().map(|v| integer(Some(v), u32::MAX)).collect::<Result<Vec<_>>>()?;
            let made = session.copy_boxes(part, what, &to).map_err(refused)?;
            return Ok(format!(r#"{{"nodes":{}}}"#, join(&made.iter().flatten().map(u32::to_string).collect::<Vec<_>>())));
        }
        "parts.share" => {
            fields(p, &["part", "node", "group", "bus", "name", "from"])?;
            let (part, what) = (integer(p.member("part"), u32::MAX)?, boxes(session, p)?);
            let bus = if p.member("bus").is_some() { Some(integer(p.member("bus"), u32::MAX)?) } else { None };
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let mut from = Vec::new();
            for f in some(p.member("from"), "from is an array of at most 256 parts, each with an optional send level")? {
                fields(f, &["part", "level"])?;
                from.push((integer(f.member("part"), u32::MAX)?, if f.member("level").is_some() { Some(number(f.member("level"))?) } else { None }));
            }
            let id = session.share_boxes(part, what, bus, name, &from).map_err(refused)?;
            return Ok(format!(r#"{{"bus":{id}}}"#));
        }
        "parts.removeSplit" => {
            fields(p, &["part", "split"])?;
            session.remove_split(integer(p.member("part"), u32::MAX)?, integer(p.member("split"), u32::MAX)?).map_err(refused)?;
        }
        "parts.addLane" => {
            fields(p, &["part", "split"])?;
            let lane = session.add_lane(integer(p.member("part"), u32::MAX)?, integer(p.member("split"), u32::MAX)?).map_err(refused)?;
            return Ok(format!(r#"{{"lane":{lane}}}"#));
        }
        "parts.removeLane" => {
            fields(p, &["part", "split", "lane"])?;
            session
                .remove_lane(integer(p.member("part"), u32::MAX)?, integer(p.member("split"), u32::MAX)?, integer(p.member("lane"), u32::MAX)?)
                .map_err(refused)?;
        }
        "parts.lane" => {
            fields(p, &["part", "split", "lane", "zones", "level", "pan", "mute", "solo"])?;
            let (part, split, lane) = (
                integer(p.member("part"), u32::MAX)?,
                integer(p.member("split"), u32::MAX)?,
                integer(p.member("lane"), u32::MAX)?,
            );
            let mut settings = session.lane_settings(part, split, lane).unwrap_or_default();
            if p.member("zones").is_some() {
                settings.zones = zones_from(p.member("zones"))?;
            }
            if p.member("level").is_some() {
                settings.level = number(p.member("level"))?;
            }
            if p.member("pan").is_some() {
                settings.pan = number(p.member("pan"))?;
            }
            if p.member("mute").is_some() {
                settings.mute = boolean(p.member("mute"))?;
            }
            if p.member("solo").is_some() {
                settings.solo = boolean(p.member("solo"))?;
            }
            session.set_lane(part, split, lane, &settings).map_err(refused)?;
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
pub(crate) fn pads_json(map: &PadMap) -> String {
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
pub(crate) fn pads_from(v: Option<&Value>) -> Result<PadMap> {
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

/// A new node's name, "" without one: at most a library item's 256 bytes, as every graph.get carries it.
fn node_name(p: &Value) -> Result<&str> {
    let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
    if name.len() > 256 {
        return Err(invalid("a plugin's name is at most 256 bytes"));
    }
    Ok(name)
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
/// A whole number of either sign, exact in a double (json_rpc.cpp's whole: RFC 0052's plain values of a stepped parameter).
fn whole(v: Option<&Value>) -> Result<i64> {
    let n = number(v)?;
    if n.abs() > 9_007_199_254_740_992.0 || n.floor() != n {
        return Err(invalid("Integer outside permitted range"));
    }
    Ok(n as i64)
}
fn boolean(v: Option<&Value>) -> Result<bool> {
    match v {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(invalid("Expected a boolean")),
    }
}
/// A channel of ui.channels, and of session.status's uiChannels without its node.
fn ui_channel_json(c: &oscairn_clap_host::ui_channel::ChannelStatus) -> String {
    format!(
        r#"{{"name":{},"direction":"{}","kind":"{}","type":"{}","maxSize":{},"maxRate":{},"written":{},"dropped":{},"delivered":{}}}"#,
        json::quote(&c.name),
        if c.to_ui { "toUi" } else { "toPlugin" },
        if c.queue { "queue" } else { "latest" },
        if c.floats { "floats" } else { "bytes" },
        c.max_size,
        c.max_rate,
        c.written,
        c.dropped,
        c.delivered
    )
}
/// A message as numbers: a float channel's floats (one not finite, from a hostile worker, as 0), else its bytes.
fn ui_message_json(floats: bool, m: &[u8]) -> String {
    let items: Vec<String> = if floats {
        m.chunks_exact(4).filter_map(|b| b.try_into().ok().map(f32::from_ne_bytes)).map(|v| if v.is_finite() { v } else { 0. }.to_string()).collect()
    } else {
        m.iter().map(u8::to_string).collect()
    };
    join(&items)
}
/// A number as the C++ `encode` writes it (std::to_chars, shortest); its form may differ, its value does not.
fn encode(n: f64) -> String {
    format!("{n}")
}

/// transport.get's answer.
fn transport(session: &Session) -> String {
    let s = session.transport_state();
    let source = if session.clock_source() == ClockSource::Internal { "internal" } else { "midi" };
    format!(
        r#"{{"playing":{},"tempo":{},"beat":{},"clockSource":"{source}","clockOutputs":{}}}"#,
        s.playing,
        encode(s.tempo),
        encode(s.beat),
        devices_json(&s.clock_outputs)
    )
}

fn transport_set(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["playing", "tempo", "clockSource", "clockOutputs", "ramp"])?;
    let (play, tempo, source, outputs, ramp) = (p.member("playing"), p.member("tempo"), p.member("clockSource"), p.member("clockOutputs"), p.member("ramp"));
    if play.is_none() && tempo.is_none() && source.is_none() && outputs.is_none() && ramp.is_none() {
        return Err(invalid("No transport fields supplied"));
    }
    let clock_outputs = if outputs.is_some() { devices_from(outputs)? } else { Vec::new() };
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
    if outputs.is_some() {
        session.set_clock_outputs(clock_outputs).map_err(|e| invalid(&e))?;
    }
    Ok(r#"{"accepted":true}"#.to_owned())
}

fn panel_lamps(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["set"])?;
    let mut lamps = Vec::new();
    for v in array(p.member("set"), 1024, 1)? {
        fields(v, &["control", "lamp", "on", "level", "color"])?;
        let mut l = Lamp::default();
        if v.member("control").is_none() {
            l.number = Some(integer(v.member("lamp"), 1023)? as u16);
        } else {
            if v.member("lamp").is_some() {
                return Err(invalid("A lamp is a control or a lamp number, not both"));
            }
            l.control = string(v.member("control"))?.to_owned();
        }
        if v.member("on").is_some() {
            if v.member("level").is_some() || v.member("color").is_some() {
                return Err(invalid("A lamp is on/off, a level or a color, not both"));
            }
            l.on = boolean(v.member("on"))?;
        } else if v.member("level").is_some() {
            if v.member("color").is_some() {
                return Err(invalid("A lamp is on/off, a level or a color, not both"));
            }
            l.level = Some(integer(v.member("level"), 255)? as u8);
        } else {
            if v.member("color").is_none() {
                return Err(invalid("A lamp is on/off, a level or a color, not none"));
            }
            if l.control.is_empty() {
                return Err(invalid("A color names a control's lamps; give its control, not a lamp number"));
            }
            let r = array(v.member("color"), 3, 3)?;
            let [Some(c0), Some(c1), Some(c2)] = [r.first(), r.get(1), r.get(2)] else {
                return Err(invalid("Array size outside permitted range"));
            };
            l.color = Some([integer(Some(c0), 255)? as u8, integer(Some(c1), 255)? as u8, integer(Some(c2), 255)? as u8]);
        }
        lamps.push(l);
    }
    let r = session.set_lamps(&lamps).map_err(|e| Failure::new(-32005, e))?;
    let unknown: Vec<String> = r.unknown.iter().map(|u| json::quote(u)).collect();
    Ok(format!(r#"{{"supported":{},"sent":{},"unknown":{}}}"#, r.supported, r.sent, join(&unknown)))
}

/// An app's own MIDI source (#985) plays only for the client that registered it: no app speaks as another. The trusted
/// shell (no permissions) may: its Part page Piano auditions a Part wired to an app's source.
fn own_input(session: &Session, client: &JsonRpc, input: &str) -> Result<()> {
    if client.permissions.is_some() && session.is_app_source(input) && !client.app_sources.iter().any(|s| s == input) {
        return Err(invalid("That MIDI input is another app's"));
    }
    Ok(())
}

fn notes_send(session: &mut Session, client: &mut JsonRpc, p: &Value) -> Result<String> {
    fields(p, &["on", "key", "velocity", "channel", "input", "part"])?;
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
    let input = if p.member("input").is_some() {
        let name = string(p.member("input"))?;
        if name.is_empty() {
            return Err(invalid("Empty input name"));
        }
        name
    } else {
        ""
    };
    own_input(session, client, input)?;
    // A part of the Performance (#985): only its own wires from the input hear the note, whatever the others take.
    let part = if p.member("part").is_some() {
        let part = integer(p.member("part"), u32::MAX)? as u32;
        if part == 0 || !session.parts().iter().any(|x| x.id == part) {
            return Err(invalid("Unknown part")); // 0 is no part: the note for every part
        }
        part
    } else {
        0
    };
    if !session.note_to_part(on, key as i32, velocity, channel as i32, input, part).map_err(|e| invalid(&e))? {
        return Err(Failure::new(-32005, "UI note queue full; emergency release scheduled"));
    }
    let note = (key as u8, channel as u8, input.to_owned(), part);
    client.notes.retain(|held| *held != note);
    if on && velocity > 0.0 {
        client.notes.push(note);
    }
    Ok(r#"{"accepted":true}"#.to_owned())
}

/// A key twice in any object of a request, at any depth (owner, 2026-12-11: neither first nor last wins).
fn duplicated(v: &Value) -> bool {
    match v {
        Value::Array(items) => items.iter().any(duplicated),
        Value::Object(members) => {
            // A set, not a search: any app's request comes here, thousands of members in one.
            let mut seen = std::collections::HashSet::with_capacity(members.len());
            members.iter().any(|(name, value)| !seen.insert(name.as_str()) || duplicated(value))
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
fn request(session: &mut Session, client: &mut JsonRpc, relay: Option<&mut (dyn AppRelay + '_)>, v: &Value) -> Option<String> {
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
    let answer = invoke(session, client, relay, method, params.unwrap_or(&empty));
    // A request with an ID is answered; a notification is not, even when it fails.
    id?;
    Some(match answer {
        Ok(result) => format!(r#"{{"jsonrpc":"2.0","id":{token},"result":{result}}}"#),
        Err(f) => error(&token, &f),
    })
}

/// One control-free request (`session.hello`, `subscribe`, `unsubscribe` or `apps.{connect,request,answer,pong}`), dispatched
/// without touching `Session` (for `LocalServer`'s helper thread during long requests).
fn request_control_free(client: &mut JsonRpc, sequence: u64, relay: Option<&mut dyn AppRelay>, v: &Value) -> Option<String> {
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
    let p = params.unwrap_or(&empty);
    let answer = match method.as_str() {
        "session.hello" => fields(p, &[]).map(|()| HELLO.to_owned()),
        m if client.node.is_some() && m != "apps.pong" => {
            Err(Failure::with_data(-32008, format!("{method} is not open to a plugin's UI: it reaches its own plugin only"), r#"{"permissions":[]}"#))
        }
        "subscribe" | "unsubscribe" => client.permissions.map_or(Ok(()), |granted| topics_permitted(granted, method, p)).and_then(|()| client.subscribe(sequence, method, p)),
        _ => match relay {
            Some(r) => apps::call_control_free(r, method, p),
            None => Err(Failure::new(-32601, "Method not found")),
        },
    };
    id?;
    Some(match answer {
        Ok(result) => format!(r#"{{"jsonrpc":"2.0","id":{token},"result":{result}}}"#),
        Err(f) => error(&token, &f),
    })
}

/// One client's connection: an app's grants when it is one.
#[derive(Debug, Default)]
pub struct JsonRpc {
    permissions: Option<u32>,
    /// A plugin UI's connection (RFC 0048): the one node it reaches, and the performance inputs its manifest declared.
    node: Option<u32>,
    inputs: u8,
    app: String,
    attached: bool,
    released: bool,
    launched: Vec<String>,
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
    values: bool,
    last_values: Option<u64>,
    values_sent: Option<crate::session::LiveValues>, // Session::liveValues as controls.changed last sent them
    values_revision: u64,                            // Session::revision when values_sent was recorded (#1006)
    controllers: bool,
    last_controllers: Option<u64>,
    last_controllers_value: String,
    status: bool,
    last_status: Option<u64>,
    last_status_value: String,
    record: bool,
    last_record: Option<u64>,
    last_record_value: String,
    record_states: BTreeMap<u32, String>,
    /// The notes it holds (`notes.send`), by key, channel, input and part (0: none): let go when its connection ends.
    notes: Vec<(u8, u8, String, u32)>,
    /// The parameter gestures it began (`params.gesture`), by node and parameter: ended when its connection ends.
    gestures: Vec<(u32, u32)>,
    /// Virtual MIDI sources this client registered (`apps.registerSource`): unregistered when it disconnects.
    app_sources: Vec<String>,
    /// Virtual App audio input ports `(port, seq)` this client registered (`apps.registerAudio`): unregistered when it disconnects.
    app_audio_ports: Vec<(u32, u64)>,
}

impl JsonRpc {
    /// Its connection ended (a UI that crashed with a key of its piano or a knob held): the notes it holds are let go and
    /// the gestures it began ended, as no one else can say which they were.
    pub fn let_go(&mut self, session: &mut Session) {
        for (key, channel, input, part) in self.notes.drain(..) {
            if self.app_sources.contains(&input) {
                continue; // released with its source below, once
            }
            let (key, channel) = (i32::from(key), i32::from(channel));
            // Only the part it was played to lets go; a part gone since, every connection from the input.
            if part == 0 || session.note_to_part(false, key, 0.0, channel, &input, part).is_err() {
                let _ = session.note_from(false, key, 0.0, channel, &input);
            }
        }
        for (node, param) in self.gestures.drain(..) {
            session.close_gesture(node, param);
        }
        if !self.app_sources.is_empty() {
            session.unregister_app_sources(&self.app_sources);
            self.app_sources.clear();
        }
        if !self.app_audio_ports.is_empty() {
            session.unregister_app_audio_ports(&self.app_audio_ports);
            self.app_audio_ports.clear();
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// The response to a message (a request or a batch), or none when it held only notifications.
    pub fn dispatch(&mut self, session: &mut Session, message: &[u8]) -> Option<String> {
        self.dispatch_with_relay(session, message, None)
    }

    /// As `dispatch`, with an optional `AppRelay` for `apps.{front,connect,request,answer,pong}`.
    pub fn dispatch_with_relay(&mut self, session: &mut Session, message: &[u8], relay: Option<&mut dyn AppRelay>) -> Option<String> {
        self.respond(session, relay, message)
    }

    /// Dispatches a message without touching `Session`: malformed JSON/envelope errors, `session.hello`,
    /// `apps.{connect,request,answer,pong}`, or `subscribe` and `unsubscribe`, which hear the changes after `sequence`.
    pub fn dispatch_control_free(&mut self, sequence: u64, message: &[u8], relay: Option<&mut dyn AppRelay>) -> Option<String> {
        let top = |f: Failure| Some(error("null", &f));
        if message.len() > MAX_MESSAGE_BYTES {
            return top(Failure::new(-32006, "Message size limit exceeded"));
        }
        if let Some(e) = json::preflight(message, MAX_DEPTH) {
            return top(Failure::new(if e == "JSON nesting limit exceeded" { -32006 } else { -32700 }, e));
        }
        let Some(root) = json::parse(message) else { return top(Failure::new(-32700, "Parse error")) };
        request_control_free(self, sequence, relay, &root)
    }

    fn respond(&mut self, session: &mut Session, mut relay: Option<&mut (dyn AppRelay + '_)>, message: &[u8]) -> Option<String> {
        let top = |f: Failure| Some(error("null", &f));
        if message.len() > MAX_MESSAGE_BYTES {
            return top(Failure::new(-32006, "Message size limit exceeded"));
        }
        if let Some(e) = json::preflight(message, MAX_DEPTH) {
            return top(Failure::new(if e == "JSON nesting limit exceeded" { -32006 } else { -32700 }, e));
        }
        let Some(root) = json::parse(message) else { return top(Failure::new(-32700, "Parse error")) };
        let Value::Array(batch) = &root else { return request(session, self, relay, &root) };
        if batch.is_empty() {
            return top(Failure::new(-32600, "Empty batch"));
        }
        if batch.len() > MAX_BATCH {
            return top(Failure::new(-32006, "Batch limit exceeded"));
        }
        let mut responses = Vec::new();
        for v in batch {
            let r = relay.as_deref_mut().map(|r| r as &mut dyn AppRelay);
            if let Some(reply) = request(session, self, r, v) {
                responses.push(reply);
            }
        }
        (!responses.is_empty()).then(|| join(&responses))
    }

    pub fn attach(&mut self) {
        self.attached = true;
        self.released = false;
    }

    pub fn release(&mut self) {
        self.released = true;
    }

    pub fn attached(&self) -> bool {
        self.attached
    }

    pub fn released(&self) -> bool {
        self.released
    }

    pub fn app(&self) -> &str {
        &self.app
    }

    pub fn set_app(&mut self, name: String) {
        self.app = name;
    }

    pub fn permissions(&self) -> Option<u32> {
        self.permissions
    }

    pub fn launched(&self) -> &[String] {
        &self.launched
    }

    pub fn set_launched(&mut self, app: &str, running: bool) {
        self.launched.retain(|a| a != app);
        if running {
            self.launched.push(app.to_owned());
        }
    }

    /// An app's connection (RFC 0022): only the methods and topics its permissions give.
    pub fn restrict(&mut self, permissions: u32) {
        self.permissions = Some(permissions);
    }

    /// A plugin UI's connection (RFC 0048): only `NODE_METHODS`, each about `node` alone, and only the declared `inputs`.
    pub fn scope(&mut self, node: u32, inputs: u8) {
        self.node = Some(node);
        self.inputs = inputs;
    }

    pub fn node(&self) -> Option<u32> {
        self.node
    }

    /// Whether the client follows the `status` topic.
    pub(crate) fn follows_status(&self) -> bool {
        self.status
    }

    /// `subscribe` or `unsubscribe`: this connection's own state, so no `Session` is needed, only the change `sequence` it hears from.
    fn subscribe(&mut self, sequence: u64, method: &str, p: &Value) -> Result<String> {
        fields(p, &["topics", "allChanges"])?;
        let topics = array(p.member("topics"), 7, 1)?;
        let all = if p.member("allChanges").is_some() { boolean(p.member("allChanges"))? } else { false };
        for topic in topics {
            if !TOPICS.contains(&string(Some(topic))?) {
                return Err(invalid("Unknown subscription topic"));
            }
        }
        for topic in topics {
            self.subscription(sequence, string(Some(topic))?, method == "subscribe", all);
        }
        Ok(r#"{"accepted":true}"#.to_owned())
    }

    /// A topic subscribed to or left (JsonRpc::subscription).
    fn subscription(&mut self, sequence: u64, topic: &str, enabled: bool, all_changes: bool) {
        match topic {
            "params.changed" => {
                if enabled && !self.params {
                    self.params_cursor = sequence;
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
                    self.graph_cursor = sequence;
                }
                self.graph = enabled;
            }
            "controls.changed" => {
                if enabled && !self.values {
                    self.last_values = None;
                    self.values_sent = None;
                }
                self.values = enabled;
            }
            "controllers" => {
                if enabled && !self.controllers {
                    self.last_controllers = None;
                    self.last_controllers_value.clear();
                }
                self.controllers = enabled;
            }
            "status" => {
                if enabled && !self.status {
                    self.last_status = None;
                    self.last_status_value.clear();
                }
                self.status = enabled;
            }
            "record" => {
                if enabled && !self.record {
                    self.last_record = None;
                    self.record_states.clear();
                }
                self.record = enabled;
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
        // Values controls and faders play (RFC 0011's instant controls), only those that changed, at most 60 times a
        // second: what the views show and devices get back, with no graph read.
        if self.values && due(self.last_values) {
            let v = session.live_values();
            let rev = session.revision();
            // A structural graph change (such as opening a new Performance, #1006) replaces controls and parts
            // wholesale; `graph.changed` tells clients to re-read `graph.get`, so resync `values_sent` here
            // without emitting a spurious `controls.changed` that pops up the knob HUD.
            if self.graph && self.values_sent.is_some() && rev != self.values_revision {
                self.values_sent = Some(v);
                self.values_revision = rev;
            } else {
                let was = self.values_sent.as_ref();
                let controls: Vec<String> =
                    v.0.iter()
                        .filter(|c| was.is_none_or(|w| !w.0.contains(c)))
                        .map(|(id, value)| format!(r#"{{"control":{id},"value":{}}}"#, encode(*value)))
                        .collect();
                let parts: Vec<String> =
                    v.1.iter()
                        .filter(|f| was.is_none_or(|w| !w.1.contains(f)))
                        .map(|(part, level, mute, pan)| format!(r#"{{"part":{part},"level":{},"mute":{mute},"pan":{}}}"#, encode(*level), encode(*pan)))
                        .collect();
                let master = was.is_none_or(|w| w.2 != v.2 || w.3 != v.3);
                // The interval runs from the last one sent, so a move after a pause goes at the next poll.
                if !controls.is_empty() || !parts.is_empty() || master {
                    let master = if master { format!(r#","master":{{"level":{},"pan":{}}}"#, encode(v.2), encode(v.3)) } else { String::new() };
                    send("controls.changed", &format!(r#"{{"controls":{},"parts":{}{master}}}"#, join(&controls), join(&parts)));
                    self.last_values = Some(now);
                }
                self.values_sent = Some(v);
                self.values_revision = rev;
            }
        }
        // Controllers (RFC 0011's instant controls): positions and the control moved last, for learn.
        if self.controllers && due(self.last_controllers) {
            let state = controllers::state(session);
            if state != self.last_controllers_value {
                send("controllers", &state);
                self.last_controllers_value = state;
                self.last_controllers = Some(now);
            }
        }
        // Status carries CPU and memory figures that change on every look: 4 times a second is enough.
        if self.status && self.last_status.is_none_or(|last| now < last || now - last >= 250_000_000) {
            let value = session_status_json(session);
            if value != self.last_status_value {
                send("status", &value);
                self.last_status_value = value;
            }
            self.last_status = Some(now);
        }
        // Recording (RFC 0020): the takes being written and each whose state changed since, at most
        // 10 times a second.
        if self.record && self.last_record.is_none_or(|last| now < last || now - last >= 100_000_000) {
            let mut takes = Vec::new();
            let mut states = BTreeMap::new();
            for t in session.record_takes() {
                let live = matches!(t.state.as_str(), "waiting" | "recording" | "finishing");
                let prev = self.record_states.get(&t.take);
                if live || prev.is_some_and(|s| s != &t.state) {
                    takes.push(recording::take_json(&t));
                }
                if live || prev.is_some() {
                    states.insert(t.take, t.state);
                }
            }
            let value = format!(r#"{{"takes":{}}}"#, join(&takes));
            if !takes.is_empty() && value != self.last_record_value {
                send("record", &value);
                self.last_record_value = value;
            }
            self.record_states = states;
            self.last_record = Some(now);
        }
        if self.graph {
            let changes = session.changes_after(self.graph_cursor);
            if changes.lost || changes.events.iter().any(|c| c.kind == ChangeKind::Graph) {
                send("graph.changed", &format!(r#"{{"revision":{}}}"#, session.revision()));
            }
            self.graph_cursor = changes.latest;
        }
        result
    }
}

fn ports_list_json(session: &Session) -> String {
    let graph = session.graph();
    let audio_inputs: Vec<String> = graph
        .input_ports()
        .iter()
        .map(|p| {
            let name = session.input_port_name(p.id).unwrap_or_default();
            if let Some(entry) = session.app_audio_entries().iter().find(|e| e.info.port == p.id) {
                format!(
                    r#"{{"id":{},"name":{},"channels":{},"kind":"app","level":{},"mute":{},"routed":{}}}"#,
                    p.id,
                    json::quote(name),
                    p.channels,
                    encode(f64::from(entry.info.level)),
                    entry.info.mute,
                    session.is_input_port_routed(p.id)
                )
            } else {
                format!(r#"{{"id":{},"name":{},"channels":{},"kind":"device"}}"#, p.id, json::quote(name), p.channels)
            }
        })
        .collect();
    let audio_outputs: Vec<String> = graph
        .output_ports()
        .iter()
        .map(|p| {
            let name = session.output_port_name(p.id).unwrap_or_default();
            format!(r#"{{"id":{},"name":{},"channels":{},"kind":"device"}}"#, p.id, json::quote(name), p.channels)
        })
        .collect();
    let s = session.session_status();
    let endpoints = |list: &[crate::session::MidiEndpoint]| {
        let items: Vec<String> = list
            .iter()
            .map(|e| {
                let kind = match e.kind {
                    crate::session::EndpointKind::BuiltIn => "builtIn",
                    crate::session::EndpointKind::Port => "port",
                    crate::session::EndpointKind::Usb => "usb",
                    crate::session::EndpointKind::Network => "network",
                    crate::session::EndpointKind::App => "app",
                };
                format!(r#"{{"source":{},"name":{},"kind":"{}","port":{}}}"#, e.source, json::quote(&e.name), kind, e.port)
            })
            .collect();
        format!("[{}]", items.join(","))
    };
    format!(
        r#"{{"audioInputs":[{}],"audioOutputs":[{}],"midiInputs":{},"midiOutputs":{}}}"#,
        audio_inputs.join(","),
        audio_outputs.join(","),
        endpoints(&s.midi_inputs),
        endpoints(&s.midi_outputs),
    )
}

fn session_status_json(session: &Session) -> String {
    let s = session.session_status();
    let channels = |list: &[crate::session::DeviceChannel]| {
        let items: Vec<String> =
            list.iter().map(|c| format!(r#"{{"deviceChannel":{},"name":{},"available":{}}}"#, c.device_channel, json::quote(&c.name), c.available)).collect();
        format!("[{}]", items.join(","))
    };
    let endpoints = |list: &[crate::session::MidiEndpoint]| {
        let items: Vec<String> = list
            .iter()
            .map(|e| {
                let kind = match e.kind {
                    crate::session::EndpointKind::BuiltIn => "builtIn",
                    crate::session::EndpointKind::Port => "port",
                    crate::session::EndpointKind::Usb => "usb",
                    crate::session::EndpointKind::Network => "network",
                    crate::session::EndpointKind::App => "app",
                };
                format!(r#"{{"source":{},"name":{},"kind":"{}","port":{}}}"#, e.source, json::quote(&e.name), kind, e.port)
            })
            .collect();
        format!("[{}]", items.join(","))
    };
    let notices: Vec<String> = s.notices.iter().map(|n| json::quote(n)).collect();
    let mixed: Vec<String> = s
        .mixed_versions
        .iter()
        .map(|m| {
            let versions: Vec<String> = m.versions.iter().map(|v| json::quote(v)).collect();
            format!(
                r#"{{"format":{},"id":{},"name":{},"versions":[{}],"claimed":{},"soundChanges":{}}}"#,
                json::quote(&m.format), json::quote(&m.id), json::quote(&m.name), versions.join(","), m.claimed, if m.sound_changes.is_empty() { "null".into() } else { json::quote(&m.sound_changes) },
            )
        })
        .collect();
    let failures: Vec<String> =
        s.failures.iter().map(|f| format!(r#"{{"node":{},"name":{},"reason":{}}}"#, f.node, json::quote(&f.name), json::quote(&f.reason))).collect();
    let workers: Vec<String> = s
        .workers
        .iter()
        .map(|w| {
            format!(
                r#"{{"node":{},"name":{},"cpu":{},"memory":{},"block":{},"blockMax":{},"allowance":{},"late":{},"silent":{}}}"#,
                w.node,
                json::quote(&w.name),
                encode(w.cpu),
                w.memory,
                encode(w.block),
                encode(w.block_max),
                encode(w.allowance),
                w.late,
                w.silent
            )
        })
        .collect();
    let held: Vec<String> = s
        .held_notes
        .iter()
        .map(|(source, keys)| format!(r#"{{"source":{source},"keys":[{}]}}"#, keys.iter().map(u8::to_string).collect::<Vec<_>>().join(",")))
        .collect();
    let ui: Vec<String> = s
        .ui_channels
        .iter()
        .map(|(node, plugin, c)| format!(r#"{{"node":{node},"plugin":{},{}"#, json::quote(plugin), &ui_channel_json(c)[1..]))
        .collect();
    // Only while one opens: absent at rest, as in the C++ Session, which does not tell it.
    let loading = s.loading.as_ref().map(|l| format!(r#","loading":{}"#, l.json())).unwrap_or_default();
    format!(
        r#"{{"audioReady":{},"audioInputs":{},"audioOutputs":{},"audioDevice":{},"outputMode":"{}","midiInputs":{},"midiOutputs":{},"sampleRate":{},"bufferSize":{},"cpuLoad":{},"deadlineMisses":{},"lateBlocks":{},"silentBlocks":{},"badOutputBlocks":{},"audioUnderruns":{},"audioDeviceList":{},"midiPortList":{},"refusedLoads":{},"refusal":{},"mixedVersions":[{}],"ringOut":{{"cut":{},"faded":{},"chokedOlder":{},"partial":{},"panicEnded":{},"limitEnded":{},"fadeEnded":{},"kept":{},"releasedSilent":{},"releasedFaded":{}}},"graphEventDrops":{},"midiEventDrops":{},"failures":[{}],"notices":[{}],"workers":[{}],"heldNotes":[{}],"uiChannels":[{}]{loading}}}"#,
        s.audio_ready,
        channels(&s.audio_inputs),
        channels(&s.audio_outputs),
        json::quote(&s.audio_device),
        s.output_mode.as_str(),
        endpoints(&s.midi_inputs),
        endpoints(&s.midi_outputs),
        encode(s.sample_rate),
        s.buffer_size,
        encode(s.cpu_load),
        s.deadline_misses,
        s.late_blocks,
        s.silent_blocks,
        s.bad_output_blocks,
        s.audio_underruns,
        s.audio_device_list,
        s.midi_port_list,
        s.refused_loads,
        json::quote(&s.refusal),
        mixed.join(","),
        s.ring_out.cut,
        s.ring_out.faded,
        s.ring_out.choked_older,
        s.ring_out.partial,
        s.ring_out.panic_ended,
        s.ring_out.limit_ended,
        s.ring_out.fade_ended,
        s.ring_out.kept,
        s.ring_out.released_silent,
        s.ring_out.released_faded,
        s.graph_event_drops,
        s.midi_event_drops,
        failures.join(","),
        notices.join(","),
        workers.join(","),
        held.join(","),
        ui.join(","),
    )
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

    /// #513: play.set's pages are each of a plugin in the Performance, and a refused list changes nothing else.
    #[test]
    fn play_pages_name_plugins_here_and_a_refusal_sets_nothing() {
        let (mut rpc, mut session) = (JsonRpc::new(), Session::new(48000.0, 512).unwrap());
        let mut call = |params: &str| rpc.dispatch(&mut session, format!(r#"{{"jsonrpc":"2.0","id":1,"method":"play.{params}}}"#).as_bytes()).unwrap_or_default();
        assert!(call("get\"").contains(r#""pages":[]"#));
        for refused in [r#"{"view":"controls","pages":[{"node":7,"page":"Main"}]}"#, r#"{"view":"controls","pages":[{"node":7}]}"#, r#"{"view":"controls","pages":{}}"#] {
            let answer = call(&format!(r#"set","params":{refused}"#));
            assert!(answer.contains("error"), "{refused}: {answer}");
        }
        assert!(call("get\"").contains(r#""view":null"#), "nothing was set");
        assert!(call(r#"set","params":{"pages":[]}"#).contains("accepted"));
        // A list that reads but is refused (a page twice, of a plugin here) sets no view either.
        let Some(plugin) = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|p| !p.is_empty()) else { return };
        let node = session.add("memory", &plugin, "org.kick.test.memory").unwrap();
        session.commit().unwrap();
        let mut call = |params: &str| rpc.dispatch(&mut session, format!(r#"{{"jsonrpc":"2.0","id":1,"method":"play.{params}}}"#).as_bytes()).unwrap_or_default();
        let twice = format!(r#"set","params":{{"view":"controls","pages":[{{"node":{node},"page":"A"}},{{"node":{node},"page":"A"}}]}}"#);
        assert!(call(&twice).contains("a page is shown once"));
        assert!(call("get\"").contains(r#""view":null"#), "nothing was set");
        assert!(call(r#"set","params":{"pages":[{"node":"memory","page":"A"}]}"#).contains("accepted"), "a node by its name too");
        assert!(call("get\"").contains(&format!(r#""pages":[{{"node":{node},"page":"A"}}]"#)));
    }

    /// Whatever one client names and adds, a graph's reply fits the queue its connection ends past.
    #[test]
    fn names_and_controls_keep_the_graph_reply_within_a_clients_queue() {
        let (mut rpc, mut session) = (JsonRpc::new(), Session::new(48000.0, 512).unwrap());
        let mut call = |method: &str, params: String| {
            rpc.dispatch(&mut session, format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#).as_bytes()).unwrap_or_default()
        };
        let long = "\\u0001".repeat(256); // six bytes each in a reply
        for (method, of) in [("parts.add", ""), ("controls.add", ""), ("graph.add", r#""path":"/x","#), ("effects.create", r#""source":1,"#)] {
            let answer = call(method, format!(r#"{{{of}"name":"{long}x"}}"#));
            assert!(answer.contains("name is at most 256 bytes"), "{method}: {answer}");
        }
        for _ in 0..256 {
            assert!(call("parts.add", format!(r#"{{"name":"{long}"}}"#)).contains(r#""part":"#));
        }
        assert!(call("parts.add", "{}".into()).contains("at most 256 parts"));
        assert!(call("parts.name", format!(r#"{{"part":1,"name":"{long}x"}}"#)).contains("name is at most 256 bytes"));
        // Every control with the most targets one request holds, until no more is taken.
        let points = vec!["0.1"; 128].join(",");
        let target = format!(r#"{{"kind":"partLevel","part":1,"curve":{{"kind":"table","points":[{points}]}}}}"#);
        let targets = vec![target; 100].join(",");
        let full = "take as much room as they may";
        let mut last = String::new();
        for id in 1..=4097 {
            last = call("controls.add", format!(r#"{{"name":"{long}"}}"#));
            if last.contains(full) {
                break;
            }
            let answer = call("controls.targets", format!(r#"{{"control":{id},"targets":[{targets}]}}"#));
            assert!(answer.contains("accepted") || answer.contains(full), "{answer}");
        }
        assert!(last.contains(full), "{last}");
        for (method, params) in [("controls.name", r#"{"control":1,"name":"a"}"#.into()), ("controls.targets", format!(r#"{{"control":1,"targets":[{targets}]}}"#))] {
            assert!(call(method, params).contains(full), "{method}");
        }
        let graph = call("graph.get", "{}".into());
        assert!(graph.len() < crate::local_transport::MAX_QUEUED_BYTES, "{}", graph.len());
        // Room is made by taking targets, or a control, away.
        assert!(call("controls.targets", r#"{"control":1,"targets":[]}"#.into()).contains("accepted"));
        assert!(call("controls.name", format!(r#"{{"control":1,"name":"{long}x"}}"#)).contains("name is at most 256 bytes"));
        assert!(call("controls.add", "{}".into()).contains(r#""control":"#));
    }

    /// An app without a grant reaches this check, so its cost must follow the request's size: 100,000 members took minutes.
    #[test]
    fn a_request_of_many_members_is_checked_quickly() {
        let mut members: Vec<(String, Value)> = (0..100_000).map(|i| (format!("k{i}"), Value::Null)).collect();
        let started = std::time::Instant::now();
        assert!(!duplicated(&Value::Object(members.clone())));
        members.push(("k0".into(), Value::Null));
        assert!(duplicated(&Value::Array(vec![Value::Object(members)])));
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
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

    // What the controls follow is the engine's: a UI started again reads it, on its first `controllers` too (#861).
    #[test]
    fn controllers_say_the_part_and_lists_the_view_set() {
        let mut session = Session::new(48000.0, 256).unwrap();
        let mut rpc = JsonRpc::new();
        let mut ask = |session: &mut Session, method: &str, params: &str| rpc.dispatch(session, format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#).as_bytes()).unwrap();
        assert!(ask(&mut session, "controllers.get", "{}").contains(r#""result":{"part":0,"lists":false,"#));
        assert!(ask(&mut session, "controllers.view", r#"{"part":7,"lists":true}"#).contains("accepted"));
        assert!(ask(&mut session, "controllers.get", "{}").contains(r#""result":{"part":7,"lists":true,"#));
        let mut again = JsonRpc::new();
        again.dispatch(&mut session, br#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"topics":["controllers"]}}"#);
        let told = again.notifications(&mut session, 0);
        assert!(told.iter().any(|m| m.contains(r#""method":"controllers""#) && m.contains(r#""part":7,"lists":true"#)), "{told:?}");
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
        rpc.restrict(PLAY | EDIT | LIBRARY | SYSTEM);
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"system.update"}"#).unwrap().contains("system.update is not open to apps"));
        rpc.restrict(PLAY);
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"topics":["record"]}}"#)
            .unwrap()
            .contains("record needs the library permission"));
        let during_load = rpc.dispatch_control_free(0, br#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"topics":["record"]}}"#, None).unwrap();
        assert!(during_load.contains("record needs the library permission"), "{during_load}");
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"presets.list"}"#).unwrap().contains("-32602"));
        rpc.restrict(1023);
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"graph.add","params":{"path":"/x"}}"#).unwrap().contains("takes no file path"));
        // A block comes only out of the library's own folders (#17).
        let block = |rpc: &mut JsonRpc, at: &str| {
            let params = format!(r#"{{"directory":{},"block":"node-1","part":1,"index":0}}"#, json::quote(at));
            call(rpc, &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"performance.importBlock","params":{params}}}"#)).unwrap()
        };
        assert!(block(&mut rpc, "/etc").contains("takes no file path"));
        let home = crate::files::data_home().unwrap();
        for folder in ["Performances", "Sounds"] {
            let answer = block(&mut rpc, &home.join(folder).join("none").to_string_lossy());
            assert!(answer.contains("-32005"), "{folder}: {answer}");
        }
        rpc.restrict(EDIT);
        assert!(block(&mut rpc, "/etc").contains("performance.importBlock needs the library permission"));
        rpc.restrict(1023);
        for method in ["library.install", "packages.install", "packages.addPart"] {
            let asked = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{"file":"x.olib","source":"https://x","grant":{{"a":["system"]}}}}}}"#);
            assert!(call(&mut rpc, &asked).unwrap().contains("takes no grant from an app"), "{method}");
        }
        assert!(call(&mut rpc, r#"{"jsonrpc":"2.0","id":1,"method":"packages.list","params":{"source":"https://x","extra":1}}"#).unwrap().contains("-32602"));
    }

    // json_rpc.cpp:2230-2240 serves both meter methods without a fields(p, ...) check.
    #[test]
    fn meters_accept_extra_params_like_the_cpp() {
        let mut rpc = JsonRpc::new();
        for method in ["parts.meters", "wires.meters"] {
            let message = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{"extra":1}}}}"#);
            let answer = call(&mut rpc, &message).unwrap();
            assert!(answer.contains(r#""result":{"meters":[]}"#), "{method}: {answer}");
        }
    }

    #[test]
    fn session_status_reports_midi_event_drops() {
        let mut rpc = JsonRpc::new();
        let mut session = Session::new(48_000.0, 128).unwrap();
        let before = rpc.dispatch(&mut session, br#"{"jsonrpc":"2.0","id":1,"method":"session.status"}"#).unwrap();
        assert!(before.contains(r#""midiEventDrops":0"#), "{before}");
        assert!(before.contains(r#""sampleRate":48000"#), "{before}");
        assert!(before.contains(r#""bufferSize":128"#), "{before}");
        // Fill the queue (1024) with system messages (which keep() does not store in the table) so the next drops.
        let midi = session.controller_midi_input();
        for _ in 0..1024 {
            assert!(midi.push(1, &[0xF8]));
        }
        assert!(!midi.push(1, &[0xF8]));
        assert!(!midi.push(1, &[0xF8]));
        let after = rpc.dispatch(&mut session, br#"{"jsonrpc":"2.0","id":2,"method":"session.status"}"#).unwrap();
        assert!(after.contains(r#""midiEventDrops":2"#), "{after}");
    }

    #[test]
    fn port_names_follow_the_audio_layout() {
        let mut rpc = JsonRpc::new();
        let mut replay = Session::new(48_000.0, 128).unwrap();
        let answer = rpc.dispatch(&mut replay, br#"{"jsonrpc":"2.0","id":1,"method":"graph.get"}"#).unwrap();
        assert!(answer.contains(r#""audioOutputs":[{"id":0,"name":"Main""#), "{answer}");

        let mut engine = Session::with_layout_named(
            48_000.0,
            128,
            vec![oscairn_engine_core::graph::Port { id: 0, channels: 4 }],
            vec![oscairn_engine_core::graph::Port { id: 0, channels: 2 }],
            vec!["Device inputs".to_owned()],
            vec!["Device outputs".to_owned()],
        )
        .unwrap();
        let answer = rpc.dispatch(&mut engine, br#"{"jsonrpc":"2.0","id":2,"method":"graph.get"}"#).unwrap();
        assert!(answer.contains(r#""audioInputs":[{"id":0,"name":"Device inputs","channels":4,"flags":0}],"audioOutputs":[{"id":0,"name":"Device outputs""#), "{answer}");
    }
    #[test]
    fn save_sound_returned_id_feeds_from_sound() {
        struct TempHome(std::path::PathBuf);
        impl Drop for TempHome {
            fn drop(&mut self) {
                crate::files::TEST_DATA_HOME.set(None);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let home = std::env::temp_dir().join(format!("oscairn-rpc-sound-round-trip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        crate::files::TEST_DATA_HOME.set(Some(home.clone()));
        let _home = TempHome(home);

        let mut session = Session::new(48_000.0, 128).unwrap();
        let part = session.add_part("Lead", PartInput::default(), None).unwrap();
        session.commit().unwrap();
        let mut rpc = JsonRpc::new();
        let request = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"parts.saveSound","params":{{"part":{part},"name":"Check","new":true}}}}"#
        );
        let saved = rpc.dispatch(&mut session, request.as_bytes()).unwrap();
        let document = json::parse(saved.as_bytes()).unwrap();
        let id = document
            .member("result")
            .and_then(|result| result.member("id"))
            .and_then(|value| match value {
                Value::String(id) => Some(id.clone()),
                _ => None,
            })
            .unwrap();
        assert!(!id.is_empty(), "saveSound returned no Sound ID: {saved}");
        // Another Sound in the library, saved later: only the ID asked for tells the two apart.
        let other = rpc.dispatch(&mut session, request.replace("Check", "Other").as_bytes()).unwrap();
        assert!(other.contains(r#""result":{"id":"#) && !other.contains(&id), "a second Sound of its own: {other}");

        let request = format!(r#"{{"jsonrpc":"2.0","id":2,"method":"parts.fromSound","params":{{"id":"{id}"}}}}"#);
        let loaded = rpc.dispatch(&mut session, request.as_bytes()).unwrap();
        assert_eq!(session.parts().len(), 2, "the returned ID made a second part: {loaded}");
        let made = session.parts().last().unwrap();
        assert_eq!(loaded, format!(r#"{{"jsonrpc":"2.0","id":2,"result":{{"part":{}}}}}"#, made.id));
        assert_eq!((made.from.sound.as_str(), made.from.name.as_str()), (id.as_str(), "Check"), "the Sound asked for");
    }

    #[test]
    fn performance_load_does_not_emit_spurious_controls_changed() {
        let mut session = Session::new(48_000.0, 128).unwrap();
        let mut rpc = JsonRpc::new();
        let _ = rpc.dispatch(&mut session, br#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"topics":["graph.changed","controls.changed"]}}"#);
        let first = rpc.notifications(&mut session, 1_000_000_000);
        assert!(first.iter().any(|n| n.contains(r#""method":"controls.changed""#)), "initial snapshot on subscribe: {first:?}");

        // Opening a new Performance (and adding a control) bumps session.revision(); graph.changed fires,
        // NOT a spurious controls.changed that pops up the knob HUD (#1006).
        let _ = rpc.dispatch(&mut session, br#"{"jsonrpc":"2.0","id":2,"method":"performance.new","params":{}}"#);
        let ctrl = rpc.dispatch(&mut session, br#"{"jsonrpc":"2.0","id":3,"method":"controls.add","params":{"name":"Cutoff"}}"#).unwrap();
        let id = json::parse(ctrl.as_bytes())
            .unwrap()
            .member("result")
            .and_then(|r| r.member("control"))
            .and_then(|v| match v {
                Value::Number(n) => n.parse::<u64>().ok(),
                _ => None,
            })
            .unwrap();
        let after_load = rpc.notifications(&mut session, 2_000_000_000);
        assert!(after_load.iter().any(|n| n.contains(r#""method":"graph.changed""#)), "graph.changed emitted: {after_load:?}");
        assert!(!after_load.iter().any(|n| n.contains(r#""method":"controls.changed""#)), "no spurious controls.changed on load: {after_load:?}");

        // The very next genuine knob move immediately emits controls.changed without being swallowed.
        let set_req = format!(r#"{{"jsonrpc":"2.0","id":4,"method":"controls.set","params":{{"control":{id},"value":0.75}}}}"#);
        let _ = rpc.dispatch(&mut session, set_req.as_bytes());
        let after_move = rpc.notifications(&mut session, 3_000_000_000);
        assert!(after_move.iter().any(|n| n.contains(r#""method":"controls.changed""#) && n.contains("0.75")), "real knob move emits controls.changed: {after_move:?}");
    }

    #[test]
    fn wires_splice_uses_nonzero_clap_ports_preserves_mix_and_rolls_back_on_refusal() {
        use oscairn_clap_host::{Descriptor, Port as ClapPort, StandInPlugin};
        use oscairn_engine_core::graph::{GRAPH_INPUT, GRAPH_OUTPUT, Port as GraphPort};
        use std::ffi::CString;

        let mut session = Session::with_layout(
            48_000.0,
            128,
            vec![GraphPort { id: 0, channels: 2 }],
            vec![GraphPort { id: 0, channels: 2 }],
        )
        .unwrap();
        let mut rpc = JsonRpc::new();

        // JUCE-style CLAP effect: input port ID 32768, output port ID 1 (non-zero main ports).
        let juce_fx = session
            .add_stand_in(StandInPlugin {
                descriptor: Descriptor::default(),
                inputs: vec![ClapPort { id: 32768, name: CString::new("Main In").unwrap(), channels: 2, flags: 1 }],
                outputs: vec![ClapPort { id: 1, name: CString::new("Main Out").unwrap(), channels: 2, flags: 1 }],
                note_inputs: 0,
                note_outputs: 0,
                parameters: Vec::new(),
                reason: String::new(),
            })
            .unwrap();

        // Sink-only plugin with no audio outputs: splicing it must fail and roll back cleanly.
        let sink_only = session
            .add_stand_in(StandInPlugin {
                descriptor: Descriptor::default(),
                inputs: vec![ClapPort { id: 100, name: CString::new("In").unwrap(), channels: 2, flags: 1 }],
                outputs: Vec::new(),
                note_inputs: 0,
                note_outputs: 0,
                parameters: Vec::new(),
                reason: String::new(),
            })
            .unwrap();

        // Create a user audio wire with explicit channels, custom level/pan/mute/solo, and disabled state.
        let connect = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"wires.connect","params":{{"kind":"audio","from":{GRAPH_INPUT},"to":{GRAPH_OUTPUT},"fromPort":0,"toPort":0,"channels":[[0,0],[0,1]],"level":0.6,"pan":-0.25}}}}"#
        );
        let reply = rpc.dispatch(&mut session, connect.as_bytes()).unwrap();
        let wire_id = json::parse(reply.as_bytes())
            .unwrap()
            .member("result")
            .and_then(|r| r.member("wire"))
            .and_then(|v| match v {
                Value::Number(n) => n.parse::<u32>().ok(),
                _ => None,
            })
            .unwrap();
        let mix_req = format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"wires.mix","params":{{"wire":{wire_id},"level":0.6,"pan":-0.25,"mute":true,"solo":true}}}}"#
        );
        assert!(rpc.dispatch(&mut session, mix_req.as_bytes()).unwrap().contains(r#""accepted":true"#));
        let en_req = format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"wires.enable","params":{{"wire":{wire_id},"enabled":false}}}}"#
        );
        assert!(rpc.dispatch(&mut session, en_req.as_bytes()).unwrap().contains(r#""accepted":true"#));

        // Splice juce_fx into the wire atomically.
        let splice_req = format!(
            r#"{{"jsonrpc":"2.0","id":4,"method":"wires.splice","params":{{"wire":{wire_id},"node":{juce_fx}}}}}"#
        );
        let spliced = rpc.dispatch(&mut session, splice_req.as_bytes()).unwrap();
        let ids: Vec<u32> = json::parse(spliced.as_bytes())
            .unwrap()
            .member("result")
            .and_then(|r| r.member("wires"))
            .and_then(|v| match v {
                Value::Array(items) => items
                    .iter()
                    .map(|item| match item {
                        Value::Number(n) => n.parse::<u32>().ok(),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>(),
                _ => None,
            })
            .unwrap();
        assert_eq!(ids.len(), 2, "splice returns [into, out] wire ids: {spliced}");
        assert!(session.wires().iter().all(|w| w.id != wire_id), "original wire replaced");

        let into = session.wires().iter().find(|w| w.id == ids[0]).unwrap();
        assert_eq!((into.from, into.from_port, into.to, into.to_port), (GRAPH_INPUT, 0, juce_fx, 32768));
        assert_eq!(into.channels, vec![(0, 0), (0, 1)], "channels preserved on incoming wire");
        assert!((into.level - 1.0).abs() < 1e-9 && !into.mute && !into.solo && into.enabled);

        let out = session.wires().iter().find(|w| w.id == ids[1]).unwrap();
        assert_eq!((out.from, out.from_port, out.to, out.to_port), (juce_fx, 1, GRAPH_OUTPUT, 0));
        assert!((out.level - 0.6).abs() < 1e-9 && (out.pan - -0.25).abs() < 1e-9);
        assert!(out.mute && out.solo && !out.enabled, "mix/mute/solo/enabled preserved on outgoing wire");
        let out_id = out.id;

        // Refusal rollback: splicing sink_only (no audio outputs) into `out` fails and leaves `out` untouched.
        let before = session.wires().to_vec();
        let bad_req = format!(
            r#"{{"jsonrpc":"2.0","id":5,"method":"wires.splice","params":{{"wire":{out_id},"node":{sink_only}}}}}"#
        );
        let refused = rpc.dispatch(&mut session, bad_req.as_bytes()).unwrap();
        assert!(refused.contains("-32003"), "sink-only splice refused: {refused}");
        assert_eq!(session.wires(), before.as_slice(), "failed splice leaves wires completely untouched");

        // Cycle rollback: splicing juce_fx into its own outgoing wire fails and leaves wires untouched.
        let cycle_req = format!(
            r#"{{"jsonrpc":"2.0","id":6,"method":"wires.splice","params":{{"wire":{out_id},"node":{juce_fx}}}}}"#
        );
        let cycle_refused = rpc.dispatch(&mut session, cycle_req.as_bytes()).unwrap();
        assert!(cycle_refused.contains("-32003"), "cyclic splice refused: {cycle_refused}");
        assert_eq!(session.wires(), before.as_slice(), "cyclic splice rolls back cleanly");
    }

    #[test]
    fn wires_channels_updates_in_place_rejects_mismatch_and_is_idempotent() {
        use oscairn_engine_core::graph::{GRAPH_INPUT, GRAPH_OUTPUT, Port as GraphPort};

        let mut session = Session::with_layout(
            48_000.0,
            128,
            vec![GraphPort { id: 0, channels: 2 }, GraphPort { id: 1, channels: 4 }],
            vec![GraphPort { id: 0, channels: 2 }],
        )
        .unwrap();
        let mut rpc = JsonRpc::new();

        // Connect stereo input 0 -> stereo output 0 with custom mix and disabled state.
        let connect = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"wires.connect","params":{{"kind":"audio","from":{GRAPH_INPUT},"to":{GRAPH_OUTPUT},"fromPort":0,"toPort":0,"level":0.7,"pan":0.3}}}}"#
        );
        let reply = rpc.dispatch(&mut session, connect.as_bytes()).unwrap();
        let wire_id = json::parse(reply.as_bytes())
            .unwrap()
            .member("result")
            .and_then(|r| r.member("wire"))
            .and_then(|v| match v {
                Value::Number(n) => n.parse::<u32>().ok(),
                _ => None,
            })
            .unwrap();
        let mix_req = format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"wires.mix","params":{{"wire":{wire_id},"level":0.7,"pan":0.3,"mute":true,"solo":false}}}}"#
        );
        assert!(rpc.dispatch(&mut session, mix_req.as_bytes()).unwrap().contains(r#""accepted":true"#));
        let en_req = format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"wires.enable","params":{{"wire":{wire_id},"enabled":false}}}}"#
        );
        assert!(rpc.dispatch(&mut session, en_req.as_bytes()).unwrap().contains(r#""accepted":true"#));

        // Update channels in place to Mono L.
        let mono_l = format!(
            r#"{{"jsonrpc":"2.0","id":4,"method":"wires.channels","params":{{"wire":{wire_id},"channels":[[0,0],[0,1]]}}}}"#
        );
        assert!(rpc.dispatch(&mut session, mono_l.as_bytes()).unwrap().contains(r#""accepted":true"#));
        let w = session.wires().iter().find(|w| w.id == wire_id).unwrap();
        assert_eq!(w.channels, vec![(0, 0), (0, 1)]);
        assert!((w.level - 0.7).abs() < 1e-9 && (w.pan - 0.3).abs() < 1e-9 && w.mute && !w.solo && !w.enabled);

        // Idempotent on rapid double-tap with identical payload.
        assert!(rpc.dispatch(&mut session, mono_l.as_bytes()).unwrap().contains(r#""accepted":true"#));
        assert_eq!(session.wires().len(), 1);
        assert_eq!(session.wires()[0].id, wire_id);
        assert_eq!(session.wires()[0].channels, vec![(0, 0), (0, 1)]);

        // Out-of-range channel mapping is refused WITHOUT deleting or modifying the wire.
        let bad = format!(
            r#"{{"jsonrpc":"2.0","id":5,"method":"wires.channels","params":{{"wire":{wire_id},"channels":[[2,0],[2,1]]}}}}"#
        );
        assert!(rpc.dispatch(&mut session, bad.as_bytes()).unwrap().contains("-32003"));
        let w = session.wires().iter().find(|w| w.id == wire_id).unwrap();
        assert_eq!(w.channels, vec![(0, 0), (0, 1)]);

        // Mismatched 4ch -> 2ch wire: clearing channels to [] (auto-match) is refused without deleting the wire.
        let connect_4ch = format!(
            r#"{{"jsonrpc":"2.0","id":6,"method":"wires.connect","params":{{"kind":"audio","from":{GRAPH_INPUT},"to":{GRAPH_OUTPUT},"fromPort":1,"toPort":0,"channels":[[0,0],[1,1]]}}}}"#
        );
        let reply4 = rpc.dispatch(&mut session, connect_4ch.as_bytes()).unwrap();
        let wire4 = json::parse(reply4.as_bytes())
            .unwrap()
            .member("result")
            .and_then(|r| r.member("wire"))
            .and_then(|v| match v {
                Value::Number(n) => n.parse::<u32>().ok(),
                _ => None,
            })
            .unwrap();
        let clear4 = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"wires.channels","params":{{"wire":{wire4},"channels":[]}}}}"#
        );
        assert!(rpc.dispatch(&mut session, clear4.as_bytes()).unwrap().contains("-32003"));
        let w4 = session.wires().iter().find(|w| w.id == wire4).unwrap();
        assert_eq!(w4.channels, vec![(0, 0), (1, 1)]);
    }

    #[test]
    fn graph_add_and_session_refuse_oscairn_self_plugin() {
        let mut session = Session::new(48_000.0, 64).unwrap();
        for id in ["org.oscairn.oscairn", "Org.Oscairn.Oscairn"] {
            let err = session.add("Oscairn", "/nonexistent/Oscairn.clap", id).unwrap_err();
            assert!(err.contains("Oscairn cannot load itself as a plugin"), "{id}: {err}");
        }

        let mut rpc = JsonRpc::new();
        let req = r#"{"jsonrpc":"2.0","id":1,"method":"graph.add","params":{"name":"Oscairn","path":"/nonexistent/Oscairn.clap","pluginId":"org.oscairn.oscairn"}}"#;
        let reply = rpc.dispatch(&mut session, req.as_bytes()).unwrap();
        assert!(reply.contains("Oscairn cannot load itself as a plugin"), "{reply}");
    }
}
