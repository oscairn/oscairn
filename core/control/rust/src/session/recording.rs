// SPDX-License-Identifier: AGPL-3.0-or-later
//! Recording and capture (RFC 0049 step 4.7, RFC 0020): capture buffer setting and policy
//! (`capture.policy`, `capture.buffer`), retroactive buffer (`record.retro`), live RT recording
//! (`record.start`, `record.stop`, `record.play`), disk-backed take discovery and management
//! (`record.get`, `record.takes`, `record.delete`, `record.rename`, `record.storage`), and
//! background tap updates / ring reclamation in [`Session::service_recording`].

use super::{channels_of, main_port, pairs, sends_audio, Lamp, Session, Wire, WireKind, WireOwner, GRAPH_INPUT, GRAPH_OUTPUT};
use crate::files::{data_home, library::time_known, write_atomically};
use crate::json::{self, Value};
pub use oscairn_engine_core::recorder::{
    From as RecordFrom, Overrun, Recorder, RecorderAudio, Start as RecordWhen, Take, Until as RecordUntil,
};
use oscairn_engine_core::recorder::{AudioTap, Error as EngineError, NoteTap, Source, Taps};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Maximum channels per audio tap (`Graph::maxAudioChannels`).
const MAX_AUDIO_CHANNELS: u32 = 256;
/// Maximum `take.json` size read from disk (1 MiB, `session.cpp`'s `readTake`).
const MAX_TAKE_JSON_BYTES: u64 = 1 << 20;
/// Discrete capture buffer choices in seconds, beside Off (0) (`Session::captureBufferChoices`).
const CAPTURE_CHOICES: [f64; 5] = [10.0, 15.0, 30.0, 60.0, 120.0];
/// First ID assigned to takes discovered on disk (`Session::nextFound_`), apart from live takes.
const FIRST_FOUND_ID: u32 = 1 << 24;

/// A failure returned by a recording or capture operation, mapped to C++ JSON-RPC codes in `rpc::recording`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordError {
    Invalid(String),
    Memory(String),
    Busy(String),
    Retro(String),
    Drive(String),
    Other(String),
}

impl From<EngineError> for RecordError {
    fn from(err: EngineError) -> Self {
        match err {
            EngineError::Invalid(m) => Self::Invalid(m),
            EngineError::Busy(m) => Self::Busy(m),
            EngineError::Retro(m) => Self::Retro(m),
            EngineError::Io(m) => Self::Drive(m),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapKind {
    Output,
    Input,
    Part,
    Node,
    Notes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordTap {
    pub kind: TapKind,
    pub port: u32,
    pub part: u32,
    pub node: u32,
    pub pre_fader: bool,
}

impl Default for RecordTap {
    fn default() -> Self {
        Self { kind: TapKind::Output, port: 0, part: 0, node: 0, pre_fader: false }
    }
}

#[derive(Debug)]
pub(super) struct State {
    pub(super) recorder: Recorder,
    pub(super) capture_buffer: f64,
    capture_buffer_default: f64,
    capture_buffer_max: f64,
    retro_taps: Vec<RecordTap>,
    record_taps: Vec<(u32, Vec<RecordTap>)>,
    record_wires: Vec<Wire>,
    record_revision: u64,
    scanned: Vec<Take>,
    scanned_at: Option<SystemTime>,
    take_ids: BTreeMap<String, u32>,
    next_found: u32,
    /// The panel's record button pressed since the last service, which starts or ends a take.
    pub(super) pressed: bool,
    /// Whether the record lamp was last set lit; none before the first service.
    lamp: Option<bool>,
}

impl State {
    pub(super) fn new(rate: f64, frames: u32) -> (Self, RecorderAudio) {
        let (mut recorder, audio) = Recorder::new(rate, frames);
        recorder.set_disk_space_fn(|p| crate::sys::disk_space(p).ok().map(|(avail, _)| avail));
        let state = Self {
            recorder,
            capture_buffer: 30.0,
            capture_buffer_default: 30.0,
            capture_buffer_max: 120.0,
            retro_taps: Vec::new(),
            record_taps: Vec::new(),
            record_wires: Vec::new(),
            record_revision: 0,
            scanned: Vec::new(),
            scanned_at: None,
            take_ids: BTreeMap::new(),
            next_found: FIRST_FOUND_ID,
            pressed: false,
            lamp: None,
        };
        (state, audio)
    }
}

fn choices_for(max_seconds: f64) -> Vec<f64> {
    let mut out = Vec::with_capacity(CAPTURE_CHOICES.len() + 1);
    out.push(0.0);
    for s in CAPTURE_CHOICES {
        if max_seconds == 0.0 || s <= max_seconds {
            out.push(s);
        }
    }
    out
}

/// Reads the persisted `capture-buffer` choice as `Session::Session` does (`session.cpp:56-59`).
/// Missing or malformed input and values outside the allowed choices keep the default `30.0`.
pub(super) fn saved_capture_buffer() -> f64 {
    let text = data_home().ok().and_then(|h| fs::read_to_string(h.join("capture-buffer")).ok()).unwrap_or_default();
    if let Some(kept) = parse_leading_f64(&text) {
        if choices_for(120.0).contains(&kept) { return kept; }
    }
    30.0
}

fn parse_leading_f64(text: &str) -> Option<f64> {
    let token = text.split_whitespace().next()?;
    token.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn parse_leading_u64(text: &str) -> Option<u64> {
    let token = text.split_whitespace().next()?;
    token.parse::<u64>().ok()
}

fn sanitize_title(s: &str) -> String {
    s.chars().map(|c| if (c as u32) < 0x20 || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect()
}

fn is_live(take: &Take) -> bool {
    matches!(take.state.as_str(), "waiting" | "recording" | "finishing")
}

fn json_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn json_number(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(s)) => s.parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(0.0),
        _ => 0.0,
    }
}

fn json_u64(v: Option<&Value>) -> u64 {
    json_number(v).max(0.0) as u64
}

fn read_take(folder: &Path) -> Option<Take> {
    let path = folder.join("take.json");
    let meta = fs::metadata(&path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_TAKE_JSON_BYTES {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    let doc = json::parse(&bytes)?;
    if json_string(doc.member("format")) != "oscairn.take" {
        return None;
    }
    let mut state = json_string(doc.member("state"));
    let mut error = json_string(doc.member("error"));
    if state != "done" && state != "failed" {
        state = "failed".to_owned();
        if error.is_empty() {
            error = "not closed".to_owned();
        }
    }
    let mut files = Vec::new();
    if let Some(Value::Array(items)) = doc.member("files") {
        for item in items {
            let f = json_string(item.member("file"));
            // A file of the take's own folder, by name: take.json is read from disk, so no path leads out of it.
            if !f.is_empty() && Path::new(&f).file_name().is_some_and(|n| n == f.as_str()) {
                files.push(f);
            }
        }
    }
    let mut overruns = Vec::new();
    if let Some(Value::Array(items)) = doc.member("overruns") {
        for item in items {
            if let Value::Array(pair) = item {
                if let (Some(start), Some(frames)) = (pair.first(), pair.get(1)) {
                    overruns.push(Overrun { start: json_u64(Some(start)), frames: json_u64(Some(frames)) });
                }
            }
        }
    }
    Some(Take {
        take: 0,
        state,
        folder: folder.to_string_lossy().into_owned(),
        error,
        files,
        start: json_u64(doc.member("start")),
        frames: json_u64(doc.member("frames")),
        overruns,
        dropped_notes: json_u64(doc.member("droppedNotes")),
        sample_rate: json_number(doc.member("sampleRate")),
        behind: false,
        playing: false,
    })
}

fn recordings_root() -> Result<PathBuf, RecordError> {
    data_home().map(|h| h.join("recordings")).map_err(RecordError::Other)
}

impl Session {
    fn default_taps(&self) -> Vec<RecordTap> {
        let mut out = Vec::with_capacity(2);
        if let Some(first) = self.graph.output_ports().first() {
            out.push(RecordTap { kind: TapKind::Output, port: first.id, ..RecordTap::default() });
        }
        out.push(RecordTap { kind: TapKind::Notes, ..RecordTap::default() });
        out
    }

    /// A port's first channel offset, channel count, and name (parts.cpp's `compileTaps::first`).
    fn port_offset(&self, node: u32, port: u32, input: bool) -> Option<(u32, u32, String)> {
        if node == GRAPH_INPUT || node == GRAPH_OUTPUT {
            if input != (node == GRAPH_OUTPUT) {
                return None;
            }
            let ports = if input { self.graph.output_ports() } else { self.graph.input_ports() };
            let mut offset = 0_u32;
            for p in ports {
                if p.id == port {
                    let name = if input { self.output_port_name(port).unwrap_or("Main") } else { self.input_port_name(port).unwrap_or("Input") };
                    return Some((offset, p.channels, name.to_owned()));
                }
                offset = offset.saturating_add(p.channels);
            }
            return None;
        }
        self.graph.node(node)?.host.ports(input, |list| {
            let mut offset = 0_u32;
            for p in list {
                if p.id == port {
                    return Some((offset, p.channels, p.name.to_string_lossy().into_owned()));
                }
                offset = offset.saturating_add(p.channels);
            }
            None
        })
    }

    /// `Session::compileTaps` (parts.cpp:1307-1415).
    fn compile_taps(&mut self, taps: &[RecordTap], strict: bool) -> Result<Taps, RecordError> {
        let mut out = Taps::default();
        for t in taps {
            match t.kind {
                TapKind::Output => {
                    let tap = self.compile_port_tap(GRAPH_OUTPUT, t.port, true, "", strict)?;
                    out.audio.push(tap);
                }
                TapKind::Input => {
                    let tap = self.compile_port_tap(GRAPH_INPUT, t.port, false, "", strict)?;
                    out.audio.push(tap);
                }
                TapKind::Node => {
                    let Some(node) = self.graph.node(t.node) else {
                        if strict {
                            return Err(RecordError::Invalid("unknown node".into()));
                        }
                        out.audio.push(AudioTap { name: format!("Node {}", t.node), channels: 0, sources: Vec::new() });
                        continue;
                    };
                    let mut id = t.port;
                    let (has_zero, port_count, port_name) = node.host.ports(false, |ps| {
                        let has_zero = ps.iter().any(|p| p.id == 0);
                        let pname = ps.iter().find(|p| p.id == id).map(|p| p.name.to_string_lossy().into_owned());
                        (has_zero, ps.len(), pname)
                    });
                    if id == 0 && !has_zero && sends_audio(&self.graph, t.node) {
                        if let Ok(main) = main_port(&self.graph, t.node, false) {
                            id = main;
                        }
                    }
                    let mut name = self
                        .nodes
                        .get(&t.node)
                        .filter(|n| !n.is_empty())
                        .cloned()
                        .unwrap_or_else(|| node.host.descriptor(|d| d.name.to_string_lossy().into_owned()));
                    if port_count > 1 {
                        let suffix = if id == t.port {
                            port_name
                        } else {
                            node.host.ports(false, |ps| ps.iter().find(|p| p.id == id).map(|p| p.name.to_string_lossy().into_owned()))
                        };
                        if let Some(s) = suffix {
                            name.push(' ');
                            name.push_str(&s);
                        }
                    }
                    let tap = self.compile_port_tap(t.node, id, false, &name, strict)?;
                    out.audio.push(tap);
                }
                TapKind::Part => {
                    let Some(part) = self.parts.iter().find(|p| p.id == t.part).cloned() else {
                        if strict {
                            return Err(RecordError::Invalid("unknown part".into()));
                        }
                        out.audio.push(AudioTap { name: format!("Part {}", t.part), channels: 0, sources: Vec::new() });
                        continue;
                    };
                    let mut wires = self.wires.clone();
                    if t.pre_fader {
                        let saved_parts = self.parts.clone();
                        let saved_next = self.next_wire;
                        for p in &mut self.parts {
                            p.solo = false;
                        }
                        let mut open = part.clone();
                        open.level = 1.0;
                        open.pan = 0.0;
                        open.mute = false;
                        let _ = self.build_part(&open);
                        std::mem::swap(&mut wires, &mut self.wires);
                        self.parts = saved_parts;
                        self.next_wire = saved_next;
                    }
                    let mut soloed: BTreeSet<(u32, u32)> = BTreeSet::new();
                    for w in &wires {
                        if w.kind == WireKind::Audio && w.solo {
                            soloed.insert((w.to, w.to_port));
                        }
                    }
                    let mut gains: BTreeMap<(u32, u32, u32, [u8; 4]), f64> = BTreeMap::new();
                    let mut name = if part.name.is_empty() { format!("Part {}", part.id) } else { part.name.clone() };
                    if t.pre_fader {
                        name.push_str(" pre-fader");
                    }
                    let mut channels = 0_u32;
                    for w in &wires {
                        if w.kind != WireKind::Audio || w.owner != WireOwner::Part || w.part != part.id || !w.fader {
                            continue;
                        }
                        let m = channels_of(&self.graph, w.to, w.to_port, true);
                        if let Some(ch) = m {
                            channels = channels.max(ch);
                        }
                        let mut slots = [0_u8; 4];
                        let mut live = !t.pre_fader && w.live && w.faders.len() <= slots.len();
                        for (i, fader_part) in w.faders.iter().enumerate() {
                            if !live {
                                break;
                            }
                            if let (Some(&s), Some(dst)) = (self.fader_slots.get(fader_part), slots.get_mut(i)) {
                                *dst = s;
                            } else {
                                live = false;
                            }
                        }
                        if !live {
                            slots = [0; 4];
                        }
                        let pan = if live && w.send == 0 && m == Some(2) && w.share == 0.0 && w.faders.len() + 2 <= slots.len() {
                            self.pan_slots.get(&part.id).copied()
                        } else {
                            None
                        };
                        let send = if live && w.send != 0 && w.faders.len() + 2 <= slots.len() && self.live_send(part.id, w.send) {
                            self.send_slots.get(&(part.id, w.send)).copied().unwrap_or(0)
                        } else {
                            0
                        };
                        let silent = (if live { w.fixed_mute } else { w.mute })
                            || (soloed.contains(&(w.to, w.to_port)) && !w.solo)
                            || !w.enabled
                            || self.disabled.contains(&w.to)
                            || self.rung_out.contains(&w.from);
                        if silent {
                            continue;
                        }
                        let Some((at, _, _)) = self.port_offset(w.from, w.from_port, false) else { continue };
                        let centered = if pan.is_some() { Wire { pan: 0.0, ..w.clone() } } else { w.clone() };
                        let Some(compiled) = pairs(&self.graph, &centered, 1.0) else { continue };
                        let scale = if live { if send != 0 { w.unsent } else { w.fixed } } else { w.level };
                        for (from_ch, to_ch, gain) in compiled {
                            let mut s = slots;
                            let mut next = w.faders.len();
                            if let Some([left, right]) = pan {
                                if let Some(dst) = s.get_mut(next) {
                                    *dst = if to_ch != 0 { right } else { left };
                                }
                                next += 1;
                            }
                            if send != 0 {
                                if let Some(dst) = s.get_mut(next) {
                                    *dst = send;
                                }
                            }
                            let entry = gains.entry((w.from, at.saturating_add(from_ch), to_ch, s)).or_insert(0.0);
                            *entry += gain * scale;
                        }
                    }
                    let sources = gains
                        .into_iter()
                        .map(|((node, channel, to, live), gain)| Source { node, channel, to, gain: gain as f32, live })
                        .collect();
                    if channels == 0 {
                        channels = 2;
                    }
                    out.audio.push(AudioTap { name, channels, sources });
                }
                TapKind::Notes => {
                    if t.part != 0 {
                        let part = self.parts.iter().find(|p| p.id == t.part);
                        if part.is_none() && strict {
                            return Err(RecordError::Invalid("unknown part".into()));
                        }
                        let name = match part {
                            Some(p) if !p.name.is_empty() => p.name.clone(),
                            _ => format!("Part {}", t.part),
                        };
                        let mut nodes = Vec::new();
                        for w in &self.wires {
                            if w.kind == WireKind::Notes && w.owner == WireOwner::Part && w.part == t.part && w.from == GRAPH_INPUT {
                                nodes.push(w.to);
                            }
                        }
                        out.notes.push(NoteTap { name, nodes, emitted: false });
                    } else if t.node != 0 {
                        if self.graph.node(t.node).is_none() && strict {
                            return Err(RecordError::Invalid("unknown node".into()));
                        }
                        let name = self.nodes.get(&t.node).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| format!("Node {}", t.node));
                        out.notes.push(NoteTap { name, nodes: vec![t.node], emitted: true });
                    } else {
                        out.notes.push(NoteTap { name: "Input".into(), nodes: vec![GRAPH_INPUT], emitted: false });
                    }
                }
            }
        }
        Ok(out)
    }

    fn compile_port_tap(&self, node: u32, id: u32, input: bool, default_name: &str, strict: bool) -> Result<AudioTap, RecordError> {
        let mut tap = AudioTap { name: default_name.to_owned(), channels: 0, sources: Vec::new() };
        if let Some((offset, channels, port_name)) = self.port_offset(node, id, input) {
            tap.channels = channels;
            if tap.name.is_empty() {
                tap.name = port_name;
            }
            for c in 0..channels {
                tap.sources.push(Source { node, channel: offset.saturating_add(c), to: c, gain: 1.0, live: [0; 4] });
            }
        } else if strict {
            return Err(RecordError::Invalid("no such audio port".into()));
        }
        Ok(tap)
    }

    fn admit_recording(&self, adding: u64, freeing: u64) -> Result<(), RecordError> {
        let ceiling = self.recording_ceiling();
        if ceiling == 0 {
            return Ok(());
        }
        let committed = self.committed_memory().saturating_sub(freeing);
        if committed.saturating_add(adding) > ceiling {
            let need_mib = adding >> 20;
            let left_mib = ceiling.saturating_sub(committed) >> 20;
            return Err(RecordError::Memory(format!(
                "recording needs {need_mib} MiB of memory; {left_mib} MiB is left beside the Performance"
            )));
        }
        Ok(())
    }

    /// The panel's record button, as the Recordings app's: a take of the default taps, or the one recording ends.
    pub(super) fn service_record_button(&mut self) {
        if !std::mem::take(&mut self.recording.pressed) {
            return;
        }
        let toggled = match self.recording.recorder.recording() {
            0 => self.record_start(&[], "", RecordWhen::default()).map(drop),
            take => self.record_stop(take),
        };
        if let Err(e) = toggled {
            use RecordError::*;
            let (Invalid(why) | Memory(why) | Busy(why) | Retro(why) | Drive(why) | Other(why)) = e;
            eprintln!("oscairn: the record button: {why}");
        }
    }

    pub(super) fn service_recording(&mut self) {
        self.recording.recorder.service();
        // A take that ended (a stop, an error, a set length) follows no edit: its taps go now, not at the next edit, and
        // with the last gone the wires are no longer compared on every pass (issue 876).
        let recorder = &self.recording.recorder;
        self.recording.record_taps.retain(|(take, _)| recorder.fed(*take));
        // The panel's record lamp (issue 345): off when a take ends any way (a stop, an error, a set length), and set once on
        // startup, so one left lit by an engine before a restart goes off.
        let recording = self.recording.recorder.recording() != 0;
        if self.recording.lamp.replace(recording) != Some(recording) {
            if let Err(e) = self.set_lamps(&[Lamp { control: "record".into(), on: recording, ..Lamp::default() }]) {
                eprintln!("oscairn: the record lamp: {e}");
            }
        }
        if (!self.recording.record_taps.is_empty() || !self.recording.retro_taps.is_empty())
            && (self.revision != self.recording.record_revision || self.wires != self.recording.record_wires)
        {
            let record_taps = std::mem::take(&mut self.recording.record_taps);
            let mut kept = Vec::with_capacity(record_taps.len());
            for (id, taps) in record_taps {
                if let Ok(compiled) = self.compile_taps(&taps, false) {
                    if self.recording.recorder.update(id, &compiled) {
                        kept.push((id, taps));
                    }
                }
            }
            self.recording.record_taps = kept;
            if !self.recording.retro_taps.is_empty() {
                let retro_taps = self.recording.retro_taps.clone();
                if let Ok(compiled) = self.compile_taps(&retro_taps, false) {
                    self.recording.recorder.update_retro(&compiled);
                }
            }
            self.recording.record_revision = self.revision;
            self.recording.record_wires.clone_from(&self.wires);
        }
    }

    pub fn set_capture_buffer_policy(&mut self, default_seconds: f64, max_seconds: f64) {
        self.recording.capture_buffer_default = default_seconds;
        self.recording.capture_buffer_max = max_seconds;
    }

    pub fn capture_buffer(&self) -> f64 {
        self.recording.capture_buffer
    }

    pub fn capture_buffer_default(&self) -> f64 {
        self.recording.capture_buffer_default
    }

    pub fn capture_buffer_max(&self) -> f64 {
        self.recording.capture_buffer_max
    }

    pub fn capture_buffer_choices(&self) -> Vec<f64> {
        choices_for(self.recording.capture_buffer_max)
    }

    pub fn capture_buffer_bytes(&mut self, seconds: f64) -> Result<u64, RecordError> {
        if !seconds.is_finite() || seconds <= 0.0 {
            return Ok(0);
        }
        let taps = self.default_taps();
        let compiled = self.compile_taps(&taps, true)?;
        Ok(Recorder::retro_bytes(seconds, &compiled, self.rate, self.frames))
    }

    pub fn set_capture_buffer(&mut self, seconds: f64) -> Result<(), RecordError> {
        let choices = self.capture_buffer_choices();
        let max = self.recording.capture_buffer_max;
        if !seconds.is_finite() || !choices.contains(&seconds) {
            let suffix = if max != 0.0 && max < 120.0 { format!(" up to {} on this device", max as i64) } else { String::new() };
            return Err(RecordError::Invalid(format!("capture is Off, 10, 15, 30 or 60 seconds{suffix}")));
        }
        if max != 0.0 && seconds > max {
            return Err(RecordError::Invalid(format!("this device keeps at most {} seconds of capture", max as i64)));
        }
        self.record_retro(seconds, &[])?;
        self.recording.capture_buffer = seconds;
        let file = data_home().map_err(RecordError::Other)?.join("capture-buffer");
        write_atomically(&file, &format!("{}\n", seconds as i64)).map_err(RecordError::Other)?;
        Ok(())
    }

    pub fn record_retro(&mut self, seconds: f64, asked: &[RecordTap]) -> Result<(), RecordError> {
        if !seconds.is_finite() || !(0.0..=3600.0).contains(&seconds) {
            return Err(RecordError::Invalid("the retroactive buffer holds 0 to 3600 seconds".into()));
        }
        let taps = if asked.is_empty() { self.default_taps() } else { asked.to_vec() };
        let compiled = if seconds > 0.0 {
            let c = self.compile_taps(&taps, true)?;
            for t in &c.audio {
                if t.channels == 0 || t.channels > MAX_AUDIO_CHANNELS {
                    return Err(RecordError::Invalid("a tap needs 1 to 256 channels".into()));
                }
            }
            c
        } else {
            Taps::default()
        };
        let adding = Recorder::retro_bytes(seconds, &compiled, self.rate, self.frames);
        let freeing = self.recording.recorder.retro_committed();
        self.admit_recording(adding, freeing)?;
        self.recording.recorder.set_retro(seconds, &compiled)?;
        self.recording.retro_taps = if seconds > 0.0 { taps } else { Vec::new() };
        Ok(())
    }

    /// For tests: the takes whose taps are kept to follow edits.
    pub fn record_taps_kept(&self) -> usize {
        self.recording.record_taps.len()
    }

    /// The recorder, for tests: its memory and the take recording (`Session::recorder`).
    pub fn recorder(&self) -> &Recorder {
        &self.recording.recorder
    }

    pub fn record_retro_seconds(&self) -> f64 {
        self.recording.recorder.retro_seconds()
    }

    pub fn record_start(&mut self, asked: &[RecordTap], name: &str, when: RecordWhen) -> Result<u32, RecordError> {
        let taps = if asked.is_empty() { self.default_taps() } else { asked.to_vec() };
        if !self.recording.retro_taps.is_empty() {
            let retro_taps = self.recording.retro_taps.clone();
            if let Ok(compiled_retro) = self.compile_taps(&retro_taps, false) {
                self.recording.recorder.update_retro(&compiled_retro);
            }
        }
        let compiled = self.compile_taps(&taps, true)?;
        let stamp = if time_known() {
            crate::sys::local_timestamp()
        } else {
            let counter = data_home().map_err(RecordError::Drive)?.join("take-number");
            let last = fs::read_to_string(&counter).ok().and_then(|s| parse_leading_u64(&s)).unwrap_or(0);
            let next = last.saturating_add(1);
            write_atomically(&counter, &format!("{next}\n")).map_err(RecordError::Drive)?;
            format!("Take {next:04}")
        };
        let raw_title = if name.is_empty() { self.performance.info.name.as_str() } else { name };
        let title = sanitize_title(raw_title);
        let root = recordings_root().map_err(|e| match e {
            RecordError::Other(m) => RecordError::Drive(m),
            other => other,
        })?;
        let base_name = if title.is_empty() { stamp } else { format!("{stamp} {title}") };
        let mut folder = root.join(&base_name);
        let mut suffix = 2_u32;
        while folder.exists() {
            folder = root.join(format!("{base_name} {suffix}"));
            suffix = suffix.saturating_add(1);
        }
        let take = self.recording.recorder.start(&folder, &compiled, &title, when)?;
        if self.recording.record_taps.is_empty() {
            self.recording.record_wires.clone_from(&self.wires);
            self.recording.record_revision = self.revision;
        }
        self.recording.record_taps.push((take, taps));
        Ok(take)
    }

    pub fn record_stop(&mut self, take: u32) -> Result<(), RecordError> {
        if take == 0 || take != self.recording.recorder.recording() {
            return Err(RecordError::Invalid("that take is not recording".into()));
        }
        self.recording.recorder.stop();
        Ok(())
    }

    pub fn record_takes(&mut self) -> Vec<Take> {
        let root = recordings_root().ok();
        if let Some(root) = &root {
            match fs::metadata(root).and_then(|m| m.modified()) {
                Err(_) => {
                    self.recording.scanned.clear();
                    self.recording.scanned_at = None;
                }
                Ok(changed) if self.recording.scanned_at != Some(changed) || self.recording.scanned.is_empty() => {
                    self.recording.scanned_at = Some(changed);
                    self.recording.scanned.clear();
                    if let Ok(entries) = fs::read_dir(root) {
                        for entry in entries.flatten() {
                            if entry.path().is_dir() {
                                if let Some(take) = read_take(&entry.path()) {
                                    self.recording.scanned.push(take);
                                }
                            }
                        }
                    }
                }
                Ok(_) => {}
            }
        } else {
            self.recording.scanned.clear();
        }
        let mut out = self.recording.recorder.takes();
        out.retain(|t| is_live(t) || Path::new(&t.folder).exists());
        for s in &self.recording.scanned {
            if out.iter().any(|t| t.folder == s.folder) {
                continue;
            }
            let mut t = s.clone();
            let id = match self.recording.take_ids.get(&t.folder) {
                Some(&existing) => existing,
                None => {
                    let allocated = self.recording.next_found;
                    self.recording.next_found = self.recording.next_found.wrapping_add(1);
                    self.recording.take_ids.insert(t.folder.clone(), allocated);
                    allocated
                }
            };
            t.take = id;
            out.push(t);
        }
        let playing = self.recording.recorder.playing();
        for t in &mut out {
            t.playing = playing != 0 && t.take == playing;
        }
        out.sort_by(|a, b| Path::new(&a.folder).file_name().cmp(&Path::new(&b.folder).file_name()));
        out
    }

    fn closed_take(&mut self, take: u32) -> Result<Take, RecordError> {
        let takes = self.record_takes();
        let found = takes.into_iter().find(|t| t.take == take).ok_or_else(|| RecordError::Invalid("no such take".into()))?;
        if is_live(&found) {
            return Err(RecordError::Busy("that take is still being written".into()));
        }
        let root = recordings_root()?;
        let canonical_folder = fs::canonicalize(&found.folder).map_err(|_| RecordError::Invalid("that take is not in the recordings folder".into()))?;
        let canonical_root = fs::canonicalize(&root).map_err(|_| RecordError::Invalid("that take is not in the recordings folder".into()))?;
        if canonical_folder.parent() != Some(canonical_root.as_path()) {
            return Err(RecordError::Invalid("that take is not in the recordings folder".into()));
        }
        Ok(found)
    }

    pub fn record_delete(&mut self, take: u32) -> Result<(), RecordError> {
        let t = self.closed_take(take)?;
        if self.recording.recorder.playing() == take {
            let _ = self.recording.recorder.play(0, None);
        }
        fs::remove_dir_all(&t.folder).map_err(|e| RecordError::Other(e.to_string()))?;
        self.recording.recorder.forget(take);
        self.recording.take_ids.remove(&t.folder);
        self.recording.scanned_at = None;
        Ok(())
    }

    pub fn record_rename(&mut self, take: u32, name: &str) -> Result<(), RecordError> {
        let t = self.closed_take(take)?;
        let title = sanitize_title(name);
        let title = title.trim_end_matches([' ', '.']).trim_start_matches(' ');
        if title.is_empty() {
            return Err(RecordError::Invalid("a take's name cannot be empty".into()));
        }
        let from = PathBuf::from(&t.folder);
        let old = from.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let bytes = old.as_bytes();
        let stamped = bytes.get(..19).is_some_and(|head| {
            head.get(4) == Some(&b'-') && head.get(10) == Some(&b' ') && head.iter().all(|b| b.is_ascii_digit() || *b == b'-' || *b == b' ')
        });
        let numbered = if let Some(rest) = old.strip_prefix("Take ") {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let total = 5 + digits;
            if total >= 9 && (total == old.len() || bytes.get(total) == Some(&b' ')) { total } else { 0 }
        } else {
            0
        };
        let new_name = if stamped {
            let prefix = old.get(..19).unwrap_or_default();
            format!("{prefix} {title}")
        } else if numbered > 0 {
            let prefix = old.get(..numbered).unwrap_or_default();
            format!("{prefix} {title}")
        } else {
            title.to_owned()
        };
        let parent = from.parent().ok_or_else(|| RecordError::Invalid("that take is not in the recordings folder".into()))?;
        let base = parent.join(&new_name);
        let mut to = base.clone();
        let mut suffix = 2_u32;
        while to.exists() && to != from {
            to = parent.join(format!("{new_name} {suffix}"));
            suffix = suffix.saturating_add(1);
        }
        if to == from {
            return Ok(());
        }
        fs::rename(&from, &to).map_err(|e| RecordError::Other(e.to_string()))?;
        self.recording.recorder.forget(take);
        self.recording.take_ids.remove(&t.folder);
        self.recording.take_ids.insert(to.to_string_lossy().into_owned(), take);
        self.recording.scanned_at = None;
        Ok(())
    }

    pub fn record_play(&mut self, take: u32) -> Result<(), RecordError> {
        if take == 0 {
            self.recording.recorder.play(0, None)?;
            return Ok(());
        }
        let t = self.closed_take(take)?;
        let wav = t.files.iter().find(|f| f.len() > 4 && f.ends_with(".wav")).ok_or_else(|| RecordError::Invalid("that take has no audio to play".into()))?;
        let file = PathBuf::from(&t.folder).join(wav);
        // A FIFO or device named *.wav would block the control thread on open.
        let bytes = match fs::metadata(&file) {
            Ok(m) if !m.is_file() => return Err(RecordError::Invalid("that take has no audio to play".into())),
            m => m.map_or(0, |m| m.len()),
        };
        self.admit_recording(bytes, 0)?;
        self.recording.recorder.play(take, Some(&file))?;
        Ok(())
    }

    pub fn record_storage() -> Result<(u64, u64), String> {
        let home = data_home()?;
        let recordings = home.join("recordings");
        let at = if recordings.exists() { recordings } else { home };
        crate::sys::disk_space(&at).map_err(|e| format!("the recordings drive could not be read: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{InputKind, PartInput};
    use oscairn_clap_host::{Descriptor, Instance, Parameter, Port, StandInPlugin};
    use oscairn_engine_core::graph::Host;
    use std::ffi::CString;
    use std::sync::Arc;

    fn add_stand_in(session: &mut Session) -> Result<u32, String> {
        let parameter = Parameter {
            id: 0,
            name: CString::default(),
            module: CString::default(),
            minimum: -1.0,
            maximum: 1.0,
            default_value: 0.0,
            flags: 0,
            widget: 0,
            priority: 0,
            range_high: u32::MAX,
            group: 0,
            role: 0,
            view: 0,
            field: 0,
            index: 0,
            algorithms: Vec::new(),
            seconds: Vec::new(),
        };
        let host = Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor::default(),
            inputs: Vec::new(),
            outputs: vec![Port { id: 0, name: CString::default(), channels: 2, flags: 0 }],
            note_inputs: 0,
            note_outputs: 0,
            parameters: vec![parameter],
            reason: "test stand-in".into(),
        }));
        let node = session.graph.add_host(Arc::new(host))?;
        session.nodes.insert(node, format!("stand-in-{node}"));
        Ok(node)
    }

    fn part_tap(session: &mut Session, part: u32) -> Result<Taps, String> {
        let tap = RecordTap { kind: TapKind::Part, part, pre_fader: false, ..RecordTap::default() };
        session.compile_taps(&[tap], true).map_err(|e| format!("{e:?}"))
    }

    #[test]
    fn live_part_send_tap_uses_slot_and_fixed_gain() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 64)?;
        let source_node = add_stand_in(&mut session)?;
        let source = session.add_part("source", PartInput::default(), None)?;
        let bus = session.add_part("bus", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
        session.insert_into_part(source, 0, source_node, Default::default())?;
        session.set_send(source, bus, Some(0.5))?;
        session.commit()?;
        // compile_taps' post-fader input is the send wire itself.
        for w in &mut session.wires {
            if w.owner == WireOwner::Part && w.part == source && w.send == bus {
                w.fader = true;
            }
        }
        let (unsent, fixed, send_slot, source_fader, bus_fader) = {
            let wire = session
                .wires
                .iter()
                .find(|w| w.owner == WireOwner::Part && w.part == source && w.send == bus)
                .ok_or("no send wire")?;
            (
                wire.unsent as f32,
                wire.fixed as f32,
                *session.send_slots.get(&(source, bus)).ok_or("no send slot")?,
                *session.fader_slots.get(&source).ok_or("no source fader slot")?,
                *session.fader_slots.get(&bus).ok_or("no bus fader slot")?,
            )
        };
        assert_ne!(unsent, fixed, "the test needs distinct send gains");
        let taps = part_tap(&mut session, source)?;
        let live = taps
            .audio
            .iter()
            .flat_map(|a| a.sources.iter())
            .find(|s| s.live.contains(&send_slot))
            .ok_or("the send slot is missing from the tap")?;
        assert_eq!(live.gain, unsent);

        session.static_sends.insert((source, bus));
        let taps = part_tap(&mut session, source)?;
        let baked = taps
            .audio
            .iter()
            .flat_map(|a| a.sources.iter())
            .find(|s| s.live[0] == source_fader && s.live[1] == bus_fader && s.live[2] == 0 && s.gain == fixed)
            .ok_or("the baked send did not use its fixed gain")?;
        assert_eq!(baked.gain, fixed);
        Ok(())
    }
}
