// SPDX-License-Identifier: AGPL-3.0-or-later
//! App relay, app lifecycle, and engine lifetime/timing JSON-RPC handlers (`apps.*`,
//! `engine.{attach,release,timing}`), matching `core/control/src/json_rpc.cpp`.

use super::{array, boolean, encode, fields, integer, invalid, number, string, Failure, JsonRpc, Result, EDIT, PERMISSION_NAMES};
use crate::app_audio::{DEFAULT_CAPACITY_FRAMES, HEADER_BYTES, MAX_APP_AUDIO_PER_CLIENT, MAX_CAPACITY_FRAMES, MIN_CAPACITY_FRAMES};
use crate::json::{quote, Value};
use crate::session::Session;

/// Messages between apps (RFC 0022), relayed by a multi-client transport (`LocalServer`).
/// Each method returns its JSON result object, or `Err(reason)` which maps to `-32602`
/// (matching C++ `AppRelay` throwing `std::invalid_argument`).
pub trait AppRelay {
    /// `node`: the connection reaches that plugin node only (a plugin's UI, RFC 0048), with `inputs` its manifest's
    /// performance-input bitmask (`oscairn_package::ui::INPUTS`).
    fn connect(&mut self, app: &str, permissions: Option<u32>, node: Option<u32>, inputs: u8) -> std::result::Result<String, String>;
    fn request(&mut self, app: &str, action: &str, argument: &str) -> std::result::Result<String, String>;
    fn answer(&mut self, request: u64, result: &str) -> std::result::Result<String, String>;
    fn pong(&mut self, ping: u64) -> std::result::Result<String, String>;
}

const PLAIN_ERR: &str = "An app's ID and version are 1 to 64 letters, digits, dots, hyphens and underscores, beginning with a letter or digit and not ending in a dot";
const NAME_ERR: &str = "An app or action is named with 1 to 128 letters, digits, dots, hyphens and underscores";
const APP_ID_ERR: &str = "An app's ID is 1 to 64 letters, digits, dots, hyphens and underscores, beginning with a letter or digit and not ending in a dot";
const MAX_APP_SOURCES: usize = 8; // apps.registerSource: one connection cannot take every source number

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')
}

fn plain<'a>(p: &'a Value, field: &str) -> Result<&'a str> {
    let v = string(p.member(field))?;
    let bytes = v.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 64
        || !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        || bytes.last() == Some(&b'.')
        || !bytes.iter().copied().all(is_ident_byte)
    {
        return Err(invalid(PLAIN_ERR));
    }
    Ok(v)
}

fn name<'a>(p: &'a Value, field: &str) -> Result<&'a str> {
    let v = string(p.member(field))?;
    let bytes = v.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 || !bytes.iter().copied().all(is_ident_byte) {
        return Err(invalid(NAME_ERR));
    }
    Ok(v)
}

fn app_id(p: &Value) -> Result<&str> {
    let v = name(p, "app")?;
    let bytes = v.as_bytes();
    if bytes.len() > 64 || !bytes.first().is_some_and(u8::is_ascii_alphanumeric) || bytes.last() == Some(&b'.') {
        return Err(invalid(APP_ID_ERR));
    }
    Ok(v)
}

fn text<'a>(p: &'a Value, field: &str) -> Result<&'a str> {
    let Some(v) = p.member(field) else { return Ok("") };
    let s = string(Some(v))?;
    if s.len() > 16384 {
        return Err(invalid("An argument or result is at most 16 KiB"));
    }
    Ok(s)
}

/// Dispatches `apps.{connect,request,answer,pong}` without touching `Session` (safe for `LocalServer`'s helper thread).
pub(super) fn call_control_free(relay: &mut (dyn AppRelay + '_), method: &str, p: &Value) -> Result<String> {
    match method {
        "apps.connect" => {
            fields(p, &["app", "permissions", "node", "inputs"])?;
            let permissions = if let Some(list) = p.member("permissions") {
                let mut mask = 0u32;
                for item in array(Some(list), PERMISSION_NAMES.len(), 0)? {
                    let s = string(Some(item))?;
                    let Some(bit) = PERMISSION_NAMES.iter().position(|&n| n == s) else {
                        return Err(invalid("Unknown permission"));
                    };
                    mask |= 1u32 << bit;
                }
                Some(mask)
            } else {
                None
            };
            let app = if p.member("app").is_some() { app_id(p)? } else { "" };
            let node = p.member("node").map(|v| integer(Some(v), u32::MAX)).transpose()?;
            let inputs = if let Some(list) = p.member("inputs") {
                if node.is_none() {
                    return Err(invalid("inputs applies to a plugin UI connection (with node) only"));
                }
                let mut mask = 0u8;
                for item in array(Some(list), oscairn_package::ui::INPUTS.len(), 0)? {
                    let s = string(Some(item))?;
                    let Some(bit) = oscairn_package::ui::INPUTS.iter().position(|&n| n == s) else {
                        return Err(invalid("Expected each of notes, pedals, wheels, controls, transport at most once"));
                    };
                    if mask & (1u8 << bit) != 0 {
                        return Err(invalid("Expected each of notes, pedals, wheels, controls, transport at most once"));
                    }
                    mask |= 1u8 << bit;
                }
                mask
            } else {
                0
            };
            relay.connect(app, permissions, node, inputs).map_err(|e| Failure::new(-32602, e))
        }
        "apps.request" => {
            fields(p, &["app", "action", "argument"])?;
            let app = if p.member("app").is_some() { app_id(p)? } else { "" };
            let action = name(p, "action")?;
            let argument = text(p, "argument")?;
            relay.request(app, action, argument).map_err(|e| Failure::new(-32602, e))
        }
        "apps.answer" => {
            fields(p, &["request", "result"])?;
            let req = u64::from(integer(p.member("request"), u32::MAX)?);
            let result = text(p, "result")?;
            relay.answer(req, result).map_err(|e| Failure::new(-32602, e))
        }
        "apps.pong" => {
            fields(p, &["ping"])?;
            let ping = u64::from(integer(p.member("ping"), u32::MAX)?);
            relay.pong(ping).map_err(|e| Failure::new(-32602, e))
        }
        _ => Err(Failure::new(-32601, "Method not found")),
    }
}

/// Dispatches `engine.{attach,release,timing}` and `apps.*`.
pub(super) fn call(session: &mut Session, client: &mut JsonRpc, relay: Option<&mut (dyn AppRelay + '_)>, method: &str, p: &Value) -> Result<String> {
    match method {
        "engine.attach" => {
            fields(p, &[])?;
            client.attach();
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "engine.release" => {
            fields(p, &[])?;
            client.release();
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "engine.timing" => {
            fields(p, &["reset"])?;
            let reset = p.member("reset").is_some() && boolean(p.member("reset"))?;
            Ok(timing_json(&session.engine_timing(reset)))
        }
        "apps.removeData" => {
            fields(p, &["app"])?;
            let app = plain(p, "app")?;
            session.remove_app_data(app).map_err(|e| Failure::new(-32005, e))?;
            Ok(r#"{"removed":true}"#.to_owned())
        }
        "apps.started" | "apps.failed" => {
            fields(p, &["app", "version"])?;
            let app = plain(p, "app")?;
            let version = plain(p, "version")?;
            let kept = if method == "apps.started" { session.app_started(app, version) } else { session.app_failed(app, version) }
                .map_err(|e| Failure::new(-32005, e))?;
            Ok(format!(r#"{{"version":{}}}"#, quote(&kept)))
        }
        "apps.front" => {
            if relay.is_none() {
                return Err(Failure::new(-32601, "Method not found"));
            }
            fields(p, &["app"])?;
            session.app_front(app_id(p)?);
            Ok(r#"{"front":true}"#.to_owned())
        }
        "apps.registerSource" => {
            fields(p, &["name"])?;
            let source_name = string(p.member("name"))?; // a name to show, spaces and all: not an app ID
            if client.app_sources.len() >= MAX_APP_SOURCES {
                return Err(Failure::new(-32005, format!("at most {MAX_APP_SOURCES} MIDI sources for one connection")));
            }
            let id = session.register_app_source(source_name).map_err(|e| Failure::new(-32005, e))?;
            client.app_sources.push(source_name.to_owned());
            Ok(format!(r#"{{"source":{id}}}"#))
        }
        "apps.registerAudio" => {
            fields(p, &["name", "channels", "capacityFrames"])?;
            let port_name = string(p.member("name"))?;
            let channels = if let Some(v) = p.member("channels") {
                let c = integer(Some(v), 2)?;
                if c == 0 {
                    return Err(invalid("channels must be 1 or 2"));
                }
                c
            } else {
                2
            };
            let capacity_frames = if let Some(v) = p.member("capacityFrames") {
                let cap = integer(Some(v), MAX_CAPACITY_FRAMES)?;
                if cap < MIN_CAPACITY_FRAMES || !cap.is_power_of_two() {
                    return Err(invalid("capacityFrames must be a power of 2 from 256 to 65536"));
                }
                cap
            } else {
                DEFAULT_CAPACITY_FRAMES
            };
            if client.app_audio_ports.len() >= MAX_APP_AUDIO_PER_CLIENT {
                return Err(Failure::new(-32005, format!("at most {MAX_APP_AUDIO_PER_CLIENT} audio inputs for one connection")));
            }
            let info = session.register_app_audio(port_name, channels, capacity_frames).map_err(|e| Failure::new(-32005, e))?;
            client.app_audio_ports.push((info.port, info.seq));
            Ok(format!(
                r#"{{"port":{},"name":{},"channels":{},"capacityFrames":{},"sampleRate":{},"shmPath":{},"headerBytes":{HEADER_BYTES},"level":{},"mute":{}}}"#,
                info.port,
                quote(&info.name),
                info.channels,
                info.capacity_frames,
                info.sample_rate,
                quote(&info.shm_path.to_string_lossy()),
                encode(f64::from(info.level)),
                info.mute
            ))
        }
        "apps.unregisterAudio" => {
            fields(p, &["port"])?;
            let port = integer(p.member("port"), u32::MAX)?;
            if client.permissions.is_some() {
                let owns = session.app_audio_seq(port).is_some_and(|seq| client.app_audio_ports.contains(&(port, seq)));
                if !owns {
                    return Err(invalid("cannot unregister another connection's audio port"));
                }
            }
            session.unregister_app_audio(port).map_err(|e| Failure::new(-32005, e))?;
            client.app_audio_ports.retain(|&(p, _)| p != port);
            Ok(r#"{"unregistered":true}"#.to_owned())
        }
        "apps.setAudio" => {
            fields(p, &["port", "level", "mute"])?;
            let port = integer(p.member("port"), u32::MAX)?;
            let level = if let Some(v) = p.member("level") {
                let lvl = number(Some(v))?;
                if !lvl.is_finite() || !(0.0..=1.0).contains(&lvl) {
                    return Err(invalid("level must be between 0 and 1"));
                }
                Some(lvl as f32)
            } else {
                None
            };
            let mute = p.member("mute").map(|v| boolean(Some(v))).transpose()?;
            if client.permissions.is_some_and(|m| m & EDIT == 0) {
                let owns = session.app_audio_seq(port).is_some_and(|seq| client.app_audio_ports.contains(&(port, seq)));
                if !owns {
                    return Err(invalid("cannot change another connection's audio port"));
                }
            }
            let (level, mute) = session.set_app_audio(port, level, mute).map_err(|e| Failure::new(-32005, e))?;
            Ok(format!(r#"{{"port":{port},"level":{},"mute":{mute}}}"#, encode(f64::from(level))))
        }
        "apps.connect" | "apps.request" | "apps.answer" | "apps.pong" => {
            let Some(relay) = relay else { return Err(Failure::new(-32601, "Method not found")) };
            call_control_free(relay, method, p)
        }
        _ => Err(Failure::new(-32601, "Method not found")),
    }
}

/// engine.timing's result, as json_rpc.cpp writes Control::Timing.
fn timing_json(t: &crate::session::EngineTiming) -> String {
    use oscairn_engine_core::timing::{Histogram, Snapshot, BUCKETS, WARMUP_BLOCKS};
    let encode = super::encode;
    let histogram = |h: &Histogram| {
        let b: Vec<String> = h.counts.iter().map(u64::to_string).collect();
        format!(
            r#"{{"count":{},"max":{},"maxAt":{},"maxCpu":{},"buckets":[{}]}}"#,
            h.count(),
            encode(h.max_ns as f64 / 1e3),
            encode(h.max_at as f64 / 1e9),
            encode(h.max_cpu_ns as f64 / 1e3),
            b.join(",")
        )
    };
    let snapshot = |s: &Snapshot| format!(r#"{{"seconds":{},"steady":{},"startup":{}}}"#, encode(s.seconds), histogram(&s.steady), histogram(&s.startup));
    let texts = |v: &[String]| format!("[{}]", v.iter().map(|x| quote(x)).collect::<Vec<_>>().join(","));
    let bounds: Vec<String> = (0..BUCKETS - 1).map(|i| Histogram::upper_microseconds(i).to_string()).collect();
    let workers: Vec<String> = t
        .workers
        .iter()
        .map(|w| {
            format!(
                r#"{{"node":{},"name":{},"roundTrip":{},"allowance":{},"late":{},"silent":{},"collect":{},"wake":{},"run":{},"busy":{},"missPanics":{},"minorFaults":{},"majorFaults":{},"cpu":{},"involuntarySwitches":{},"parts":{},"guard":{{"limit":{},"took":{},"faded":{},"fadedForTotal":{},"choked":{},"fadedForLoss":{},"lost":{},"fadedForDeadline":{},"unfit":{},"importanceMismatch":{},"heldOff":{}}},"called":{},"rested":{},"events":{},"mostEvents":{},"asleep":{},"controlSilences":{}}}"#,
                w.node,
                quote(&w.name),
                snapshot(&w.round_trip),
                encode(w.allowance),
                w.late,
                w.silent,
                snapshot(&w.collect),
                snapshot(&w.wake),
                snapshot(&w.run),
                w.busy,
                w.miss_panics,
                w.minor_faults,
                w.major_faults,
                snapshot(&w.cpu),
                w.involuntary_switches,
                texts(&w.parts),
                encode(f64::from(w.guard.limit)),
                encode(f64::from(w.guard.took)),
                w.guard.faded,
                w.guard.faded_for_total,
                w.guard.choked,
                w.guard.faded_for_loss,
                w.guard.lost,
                w.guard.faded_for_deadline,
                w.guard.unfit,
                w.guard.importance_mismatch,
                w.guard.held_off,
                w.called,
                w.rested,
                w.events,
                w.most_events,
                w.asleep,
                w.control_silences
            )
        })
        .collect();
    let instances: Vec<String> = t
        .instances
        .iter()
        .map(|i| {
            format!(
                r#"{{"plugin":{},"memory":{},"inUse":{},"idle":{},"nodes":{},"parts":{},"worker":{}}}"#,
                quote(&i.plugin),
                i.memory,
                i.in_use,
                encode(i.idle),
                texts(&i.nodes),
                texts(&i.parts),
                quote(&i.worker)
            )
        })
        .collect();
    let o = &t.open;
    let lost = |l: &crate::session::Lost| format!(r#"{{"late":{},"silent":{},"busy":{},"controlSilences":{}}}"#, l.late, l.silent, l.busy, l.control_silences);
    let open = format!(
        r#"{{"name":{},"reused":{},"loaded":{},"kept":{},"total":{},"read":{},"load":{},"restore":{},"reset":{},"save":{},"beside":{},"publish":{},"callbackMax":{{"read":{},"publish":{},"after":{}}},"lost":{{"incoming":{},"outgoing":{}}}}}"#,
        quote(&o.name),
        o.reused,
        o.loaded,
        o.kept,
        encode(o.total),
        encode(o.read),
        encode(o.load),
        encode(o.restore),
        encode(o.reset),
        encode(o.save),
        encode(o.beside),
        encode(o.publish),
        encode(o.callback_max.read),
        encode(o.callback_max.publish),
        encode(o.callback_max.after),
        lost(&o.lost[0]),
        lost(&o.lost[1])
    );
    format!(
        r#"{{"warmupBlocks":{WARMUP_BLOCKS},"bucketBounds":[{}],"callback":{},"lateness":{},"workers":[{}],"instances":[{}],"cores":{},"open":{}}}"#,
        bounds.join(","),
        snapshot(&t.callback),
        snapshot(&t.lateness),
        workers.join(","),
        instances.join(","),
        quote(&t.cores),
        open
    )
}
