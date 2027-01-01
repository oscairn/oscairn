// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Audio page (ui/SETTINGS-APP.md D; AudioPage.cpp is the reference, RFC 0024's user choice): the
//! output device, the input device where the engine opens inputs, the sample rate and the buffer size, as
//! `audio.devices` offers them, each changed with `audio.set`, the capture buffer's length (`capture.buffer`,
//! issue #19), and on a device that sends its sound to a computer over USB, which pair of outputs goes
//! (`settings.usbOutput`, #435). Where the device came from and anything passed over are said beside them; a device the profile fixes is
//! shown so and cannot be changed. Listed again when the status says the devices, the device or its rate or size
//! changed. A change refused says why, and the last device plays on: the engine opens that one again if a new one does
//! not open, which is all the protection the reference has (no question, no timed revert), and so all there is here.
//! Only on a profile that does not fix the device (`Id::applies`).

use crate::client::Error;
use crate::menu;
use crate::settings_app::{choice, failed, faint, head, said, Ctx, Page, Step as Any};
use crate::{InfoLine, SettingData};
use serde_json::{json, Value};

const MIB: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// audio.devices.
    List,
    /// audio.set, of one choice.
    Set(Which),
    /// capture.buffer {} — the saved capture length and the choices.
    Buffer,
    /// capture.buffer {seconds} — a capture length chosen.
    SetBuffer,
    /// settings.usbOutput {} — what goes to a computer over USB (#435).
    Usb,
    /// settings.usbOutput {channel} — a pair chosen.
    SetUsb,
    /// audio.outputMode {} — global Main Out folding mode (#1013).
    OutputMode,
    /// audio.outputMode {mode} — a mode chosen.
    SetOutputMode,
    /// audio.outputMirrors {} — per-extra-output Main mirroring (#1032).
    OutputMirrors,
    /// audio.outputMirrors {port, mode} — an extra output port's mode chosen (#1032).
    SetOutputMirror(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Output,
    OutputMode,
    OutputMirror(u32),
    Input,
    Rate,
    Size,
    Capture,
    Usb,
}

/// One output port from `audio.outputMirrors` (#1032).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutputMirrorPort {
    pub id: u32,
    pub name: String,
    pub channels: u32,
    pub mirror_main: bool,
}

impl OutputMirrorPort {
    pub fn list_from_json(v: &Value) -> Vec<OutputMirrorPort> {
        v["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| OutputMirrorPort {
                id: p["id"].as_u64().unwrap_or(0) as u32,
                name: p["name"].as_str().unwrap_or_default().into(),
                channels: p["channels"].as_u64().unwrap_or(0) as u32,
                mirror_main: p["mode"].as_str() == Some("mirrorMain"),
            })
            .collect()
    }
}

/// The three global output modes offered by `audio.outputMode` (#1013): wire value and UI label.
pub const OUTPUT_MODES: [(&str, &str); 3] = [
    ("stereo", "Stereo"),
    ("mono-sum", "Mono Sum (L+R)"),
    ("left-only", "Left Only (L → L+R)"),
];

/// Display label for an `audio.outputMode` wire value.
pub fn output_mode_label(mode: &str) -> &'static str {
    OUTPUT_MODES.iter().find(|&&(id, _)| id == mode).map(|&(_, label)| label).unwrap_or("Stereo")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub name: String,
    pub rates: Vec<f64>,
    pub sizes: Vec<u32>,
}

/// What `audio.devices` and `audio.set` answer (json_rpc.cpp:1307-1334).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub output: String,
    pub input: String,
    pub rate: f64,
    pub size: u32,
    pub source: String,
    pub notice: String,
    pub fixed: bool,
}

impl Devices {
    pub fn from_json(v: &Value) -> Devices {
        let list = |k: &str| -> Vec<Device> {
            v[k].as_array()
                .into_iter()
                .flatten()
                .map(|d| Device {
                    name: d["name"].as_str().unwrap_or_default().into(),
                    rates: d["sampleRates"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect(),
                    sizes: d["bufferSizes"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|n| n as u32).collect(),
                })
                .collect()
        };
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Devices {
            outputs: list("outputs"),
            inputs: list("inputs"),
            output: text("output"),
            input: text("input"),
            rate: v["sampleRate"].as_f64().unwrap_or(0.),
            size: v["bufferSize"].as_u64().unwrap_or(0) as u32,
            source: text("source"),
            notice: text("notice"),
            fixed: v["fixed"].as_bool().unwrap_or(false),
        }
    }

    /// The output device that is open.
    fn open(&self) -> Option<&Device> {
        self.outputs.iter().find(|o| o.name == self.output)
    }
}

/// One discrete capture buffer choice: a length (seconds; 0 is Off) and the memory its rings cost in
/// bytes at the current rate and channels, as `capture.buffer` answers them (issue #19).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Choice {
    pub seconds: f64,
    pub memory: u64,
}

/// What `capture.buffer` answers (json_rpc.cpp:785-807, issue #19): the saved length (0: Off) and the discrete choices
/// — Off (0), 10, 15, 30, 60 and 120, only those up to the device's `max` — each with the memory its rings cost.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capture {
    pub seconds: f64,
    pub default: f64,
    pub max: f64,
    pub choices: Vec<Choice>,
}

impl Capture {
    pub fn from_json(v: &Value) -> Capture {
        let choices = v["choices"].as_array().into_iter().flatten().filter_map(|c| {
            let seconds = c["seconds"].as_f64()?;
            Some(Choice { seconds, memory: c["memory"].as_u64().unwrap_or(0) })
        }).collect();
        Capture {
            seconds: v["seconds"].as_f64().unwrap_or(0.),
            default: v["default"].as_f64().unwrap_or(0.),
            max: v["max"].as_f64().unwrap_or(0.),
            choices,
        }
    }

    /// The memory the saved length's rings cost now, 0 when it is Off (issue #19).
    fn memory(&self) -> u64 {
        self.choices.iter().find(|ch| ch.seconds == self.seconds).map(|ch| ch.memory).unwrap_or(0)
    }
}

/// What `settings.usbOutput` answers (#435): the first of the graph output channels sent, how many there are, and whether
/// this device sends any.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UsbOutput {
    pub channel: u64,
    pub channels: u64,
    pub available: bool,
}

impl UsbOutput {
    pub fn from_json(v: &Value) -> UsbOutput {
        let channels = v["channels"].as_u64().unwrap_or(0).min(256);
        let raw = v["channel"].as_u64().unwrap_or(0);
        let channel = if raw < channels { raw } else { 0 };
        UsbOutput { channel, channels, available: v["available"].as_bool().unwrap_or(false) }
    }
}

/// "Outputs 1–2 (main)", "Outputs 3–4", or "Output 5" — a pair of the outputs from channel `first` (from 0) of `channels`.
pub fn pair(first: u64, channels: u64) -> String {
    match (first, first + 1 < channels) {
        (0, true) => "Outputs 1–2 (main)".into(),
        (_, true) => format!("Outputs {}–{}", first + 1, first + 2),
        _ => format!("Output {}", first + 1),
    }
}

/// What the status says of the devices, which makes the page list them again when it changes.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    list: u64,
    device: String,
    rate: f64,
    size: u64,
}

#[derive(Default)]
pub struct Audio {
    devices: Option<Devices>,
    /// The capture buffer as the engine keeps it (issue #19).
    capture: Option<Capture>,
    /// What goes to a computer over USB (#435); none: not read, or the engine does not say.
    usb: Option<UsbOutput>,
    /// Global Main Out folding mode (#1013): "stereo", "mono-sum", or "left-only"; none while reading.
    output_mode: Option<String>,
    /// Per-extra-output Main mirroring ports from `audio.outputMirrors` (#1032).
    output_mirrors: Vec<OutputMirrorPort>,
    busy: bool,
    /// What is said while a change is out ("Opening it...").
    saying: String,
    /// Where the last refusal is said, until a change goes through.
    refusal: Option<(Which, String)>,
    list_error: String,
    seen: Option<Seen>,
    asking: Option<Which>,
}

/// "48000 Hz".
pub fn hertz(rate: f64) -> String {
    format!("{} Hz", rate.round() as i64)
}

/// "128 samples (2.7 ms)".
pub fn samples(frames: u32, rate: f64) -> String {
    format!("{frames} samples{}", if rate > 0. { format!(" ({:.1} ms)", f64::from(frames) * 1000. / rate) } else { String::new() })
}

/// "Off", or "30 s (11 MB)" — a capture buffer length as a row shows and offers it (0: Off, whose
/// memory is none): the saved length or a choice, with the memory its rings cost (issue #19).
pub fn length(seconds: f64, memory: u64) -> String {
    if seconds <= 0. {
        "Off".into()
    } else if memory >= MIB {
        format!("{} s ({} MB)", seconds.round() as i64, (memory as f64 / MIB as f64).round() as u64)
    } else {
        format!("{} s ({} KB)", seconds.round() as i64, (memory as f64 / 1024.).round() as u64)
    }
}

impl Audio {
    fn list(&mut self, c: &mut Ctx) {
        self.busy = true;
        c.ask(Any::Audio(Step::List), "audio.devices", json!({}));
    }

    /// capture.buffer {} — the saved capture length and the choices.
    fn buffer(&mut self, c: &mut Ctx) {
        self.busy = true;
        c.ask(Any::Audio(Step::Buffer), "capture.buffer", json!({}));
    }

    /// settings.usbOutput {} — what goes to a computer over USB (#435).
    fn usb(&mut self, c: &mut Ctx) {
        c.ask(Any::Audio(Step::Usb), "settings.usbOutput", json!({}));
    }

    /// audio.outputMode {} — global Main Out folding mode (#1013).
    fn output_mode(&mut self, c: &mut Ctx) {
        c.ask(Any::Audio(Step::OutputMode), "audio.outputMode", json!({}));
    }

    /// audio.outputMirrors {} — per-extra-output Main mirroring (#1032).
    fn output_mirrors(&mut self, c: &mut Ctx) {
        c.ask(Any::Audio(Step::OutputMirrors), "audio.outputMirrors", json!({}));
    }

    fn mirror_port(&self, port: u32) -> Option<&OutputMirrorPort> {
        self.output_mirrors.iter().find(|p| p.id == port)
    }

    fn mirror_label(&self, port: u32) -> String {
        let name = self.mirror_port(port).map(|p| p.name.as_str()).filter(|n| !n.is_empty());
        match name {
            Some(n) => format!("{n} output"),
            None => format!("Output {}", port + 1),
        }
    }

    /// The rows that show, in order: Output, Output mode, per-extra-output Mirror rows (when >1 output port),
    /// Input (only where the engine lists inputs), Sample rate, Buffer size, Capture buffer, and USB to computer
    /// (only where the device sends one).
    fn shown(&self) -> Vec<Which> {
        let mut shown = vec![Which::Output, Which::OutputMode];
        if self.output_mirrors.len() > 1 {
            for p in &self.output_mirrors {
                if p.id > 0 {
                    shown.push(Which::OutputMirror(p.id));
                }
            }
        }
        if self.devices.as_ref().is_some_and(|d| !d.inputs.is_empty()) {
            shown.push(Which::Input);
        }
        shown.extend([Which::Rate, Which::Size, Which::Capture]);
        if self.usb.is_some_and(|u| u.available && u.channels > 0) {
            shown.push(Which::Usb);
        }
        shown
    }

    /// The choices a row offers, by their labels. The capture buffer offers exactly the engine's choices, which are
    /// already only those up to the device's maximum.
    fn options(&self, which: Which) -> Vec<String> {
        match which {
            Which::OutputMode => OUTPUT_MODES.iter().map(|&(_, label)| label.to_string()).collect(),
            Which::OutputMirror(_) => vec!["Independent".into(), "Mirror Main".into()],
            Which::Capture => self.capture.as_ref().map(|c| c.choices.iter().map(|ch| length(ch.seconds, ch.memory)).collect()).unwrap_or_default(),
            Which::Usb => self.usb.map(|u| (0..u.channels).step_by(2).map(|c| pair(c, u.channels)).collect()).unwrap_or_default(),
            _ => {
                let Some(d) = &self.devices else { return vec![] };
                match which {
                    Which::Output => d.outputs.iter().map(|o| o.name.clone()).collect(),
                    Which::Input => {
                        let mut opts = Vec::with_capacity(d.inputs.len() + usize::from(!d.fixed));
                        if !d.fixed {
                            opts.push("Off".into());
                        }
                        opts.extend(d.inputs.iter().map(|o| o.name.clone()));
                        opts
                    }
                    Which::Rate => d.open().map(|o| o.rates.iter().map(|r| hertz(*r)).collect()).unwrap_or_default(),
                    Which::Size => d.open().map(|o| o.sizes.iter().map(|s| samples(*s, d.rate)).collect()).unwrap_or_default(),
                    Which::OutputMode | Which::OutputMirror(_) | Which::Capture | Which::Usb => unreachable!(),
                }
            }
        }
    }

    fn current(&self, which: Which) -> String {
        if which == Which::OutputMode {
            return self.output_mode.as_deref().map(output_mode_label).unwrap_or("Reading...").into();
        }
        if let Which::OutputMirror(port) = which {
            return if self.mirror_port(port).is_some_and(|p| p.mirror_main) { "Mirror Main".into() } else { "Independent".into() };
        }
        if which == Which::Capture {
            return self.capture.as_ref().map(|c| length(c.seconds, c.memory())).unwrap_or_else(|| "Reading...".into());
        }
        if which == Which::Usb {
            return self.usb.map(|u| pair(u.channel, u.channels)).unwrap_or_default();
        }
        let Some(d) = &self.devices else { return "Reading...".into() };
        let text = match which {
            Which::Output => d.output.clone(),
            Which::Input => {
                if !d.fixed && d.input.is_empty() {
                    "Off".into()
                } else {
                    d.input.clone()
                }
            }
            Which::Rate => hertz(d.rate),
            Which::Size => samples(d.size, d.rate),
            Which::OutputMode | Which::OutputMirror(_) | Which::Capture | Which::Usb => unreachable!(),
        };
        if self.options(which).contains(&text) {
            text
        } else {
            "–".into()
        }
    }

    /// Whether the row can be changed now: not while a request is out, not a device the profile fixes, and only where
    /// there is something to choose from (AudioPage.cpp `show`).
    fn enabled(&self, which: Which) -> bool {
        if which == Which::OutputMode {
            return !self.busy && self.output_mode.is_some();
        }
        if let Which::OutputMirror(port) = which {
            return !self.busy && self.mirror_port(port).is_some();
        }
        let fixed = self.devices.as_ref().is_some_and(|d| d.fixed);
        !self.busy && self.options(which).len() > 1 && !(matches!(which, Which::Output | Which::Input) && fixed)
    }

    fn apply(&mut self, which: Which, i: usize, c: &mut Ctx) {
        if self.busy {
            return;
        }
        let Some(d) = &self.devices else { return };
        let params = match which {
            Which::Output => d.outputs.get(i).map(|o| json!({"output": o.name})),
            Which::Input => {
                if !d.fixed {
                    if i == 0 {
                        Some(json!({"input": ""}))
                    } else {
                        d.inputs.get(i - 1).map(|o| json!({"input": o.name}))
                    }
                } else {
                    d.inputs.get(i).map(|o| json!({"input": o.name}))
                }
            }
            // The handler reads the rate as an integer (json_rpc.cpp:1316).
            Which::Rate => d.open().and_then(|o| o.rates.get(i)).map(|r| json!({"sampleRate": r.round() as i64})),
            Which::Size => d.open().and_then(|o| o.sizes.get(i)).map(|s| json!({"bufferSize": s})),
            Which::OutputMode | Which::OutputMirror(_) | Which::Capture | Which::Usb => None,
        };
        let Some(params) = params else { return };
        self.busy = true;
        self.refusal = None;
        self.saying = if matches!(which, Which::Output | Which::Input) { "Opening it..." } else { "Restarting the audio device..." }.into();
        c.ask(Any::Audio(Step::Set(which)), "audio.set", params);
    }

    /// A capture buffer length chosen: capture.buffer {seconds}. Its answer `{accepted}` holds no choices, so the
    /// saved choice is read back after.
    fn set_buffer(&mut self, seconds: f64, c: &mut Ctx) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.refusal = None;
        self.saying = "Rearming the capture buffer...".into();
        c.ask(Any::Audio(Step::SetBuffer), "capture.buffer", json!({"seconds": seconds}));
    }

    /// A pair chosen: settings.usbOutput {channel}, read back after.
    fn set_usb(&mut self, channel: u64, c: &mut Ctx) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.refusal = None;
        c.ask(Any::Audio(Step::SetUsb), "settings.usbOutput", json!({"channel": channel}));
    }

    /// Global output mode chosen: audio.outputMode {mode} (#1013).
    fn set_output_mode(&mut self, mode: &'static str, c: &mut Ctx) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.refusal = None;
        c.ask(Any::Audio(Step::SetOutputMode), "audio.outputMode", json!({"mode": mode}));
    }

    /// Per-extra-output mirror mode chosen: audio.outputMirrors {port, mode} (#1032).
    fn set_output_mirror(&mut self, port: u32, mirror_main: bool, c: &mut Ctx) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.refusal = None;
        let mode = if mirror_main { "mirrorMain" } else { "independent" };
        c.ask(Any::Audio(Step::SetOutputMirror(port)), "audio.outputMirrors", json!({"port": port, "mode": mode}));
    }

    pub fn reply(&mut self, step: Step, result: Result<Value, Error>, c: &mut Ctx) {
        match (step, result) {
            (Step::List, Ok(r)) => {
                self.busy = false;
                self.list_error.clear();
                self.devices = Some(Devices::from_json(&r));
            }
            (Step::List, Err(e)) => {
                self.busy = false;
                self.list_error = e.message;
            }
            (Step::Set(which), Ok(r)) => {
                self.busy = false;
                self.saying.clear();
                self.devices = Some(Devices::from_json(&r));
                if which == Which::Output {
                    self.output_mirrors(c);
                }
            }
            // Refused, or the device did not open (the last one plays again): said by what was changed, and listed again as it is.
            (Step::Set(which), Err(e)) => {
                self.saying.clear();
                self.refusal = Some((which, e.message));
                self.list(c);
            }
            (Step::Buffer, Ok(r)) => {
                self.busy = false;
                self.capture = Some(Capture::from_json(&r));
            }
            (Step::Buffer, Err(e)) => {
                self.busy = false;
                self.refusal = Some((Which::Capture, e.message));
            }
            (Step::SetBuffer, Ok(_)) => {
                self.busy = false;
                self.saying.clear();
                // The answer holds no choices; the saved length is read back.
                self.buffer(c);
            }
            // Refused (a length not offered, or no memory): said under the row, and the saved length read back.
            (Step::SetBuffer, Err(e)) => {
                self.saying.clear();
                self.refusal = Some((Which::Capture, e.message));
                self.buffer(c);
            }
            // An engine that does not know it sends nothing over USB: no row.
            (Step::Usb, r) => self.usb = r.ok().map(|r| UsbOutput::from_json(&r)),
            (Step::SetUsb, r) => {
                self.busy = false;
                if let Err(e) = r {
                    self.refusal = Some((Which::Usb, e.message));
                }
                self.usb(c);
            }
            (Step::OutputMode, Ok(r)) => {
                self.output_mode = Some(r["mode"].as_str().unwrap_or("stereo").to_string());
            }
            (Step::OutputMode, Err(_)) => {
                self.output_mode.get_or_insert_with(|| "stereo".into());
            }
            (Step::SetOutputMode, Ok(r)) => {
                self.busy = false;
                self.output_mode = Some(r["mode"].as_str().unwrap_or("stereo").to_string());
            }
            (Step::SetOutputMode, Err(e)) => {
                self.busy = false;
                self.refusal = Some((Which::OutputMode, e.message));
                self.output_mode(c);
            }
            (Step::OutputMirrors, Ok(r)) => {
                self.output_mirrors = OutputMirrorPort::list_from_json(&r);
            }
            (Step::OutputMirrors, Err(_)) => {
                self.output_mirrors.clear();
            }
            (Step::SetOutputMirror(_), Ok(r)) => {
                self.busy = false;
                self.output_mirrors = OutputMirrorPort::list_from_json(&r);
            }
            (Step::SetOutputMirror(port), Err(e)) => {
                self.busy = false;
                self.refusal = Some((Which::OutputMirror(port), e.message));
                self.output_mirrors(c);
            }
        }
    }

    /// The device's own line: why it is the one open, and anything passed over on the way (AudioPage.cpp `show`).
    fn device_lines(&self) -> Vec<InfoLine> {
        let mut lines = vec![];
        if !self.list_error.is_empty() {
            lines.extend(failed(&format!("The devices could not be read: {}", self.list_error)));
            return lines;
        }
        let Some(d) = &self.devices else { return said("Reading...") };
        if !d.notice.is_empty() {
            lines.extend(failed(&d.notice));
        }
        lines.extend(said(if d.source == "null" {
            "No audio device: started with --audio null."
        } else if d.fixed {
            "Fixed by the device profile: its channels are wired to this device."
        } else if d.source == "user" {
            "Chosen here; it opens again at the next start."
        } else if d.source == "profile" {
            "Set when the engine started, by this device's profile or its options."
        } else {
            "The system's default device."
        }));
        lines
    }
}

impl Page for Audio {
    fn open(&mut self, c: &mut Ctx) {
        self.seen = None;
        self.refusal = None;
        self.saying.clear();
        self.list(c);
        self.output_mode(c);
        self.output_mirrors(c);
        self.buffer(c);
        self.usb(c);
    }

    fn noun(&self) -> &'static str {
        "Settings"
    }

    fn rows(&self) -> Vec<SettingData> {
        self.shown()
            .into_iter()
            .map(|w| {
                let label: String = match w {
                    Which::Output => "Output".into(),
                    Which::OutputMode => "Output mode".into(),
                    Which::OutputMirror(port) => self.mirror_label(port),
                    Which::Input => "Input".into(),
                    Which::Rate => "Sample rate".into(),
                    Which::Size => "Buffer size".into(),
                    Which::Capture => "Capture buffer".into(),
                    Which::Usb => "USB to computer".into(),
                };
                let r = choice(&label, self.current(w));
                if self.enabled(w) {
                    r
                } else {
                    faint(r)
                }
            })
            .collect()
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        let shown = self.shown();
        let which = at.and_then(|a| shown.get(a)).copied().unwrap_or(Which::Output);
        let heading: String = match which {
            Which::Output => "Output".into(),
            Which::OutputMode => "Output mode".into(),
            Which::OutputMirror(port) => self.mirror_label(port),
            Which::Input => "Input".into(),
            Which::Rate => "Sample rate".into(),
            Which::Size => "Buffer size".into(),
            Which::Capture => "Capture buffer".into(),
            Which::Usb => "USB to computer".into(),
        };
        let mut lines = vec![head(&heading)];
        lines.extend(match which {
            Which::Output => self.device_lines(),
            Which::OutputMode => said("How Main Out is folded for mono venues: Stereo (L and R), Mono Sum (L+R to both outputs), or Left Only (L to both outputs, avoiding stereo phase cancellation)."),
            Which::OutputMirror(_) => said("Independent lets you route Parts to this output separately in Routing. Mirror Main sends a copy of Main Out (after Master level and Output mode) to this output."),
            Which::Input => said("The audio inputs' device."),
            Which::Rate => {
                let one = self.devices.as_ref().is_some_and(|d| d.fixed && d.open().is_some_and(|o| o.rates.len() == 1));
                said(if one { "Fixed by the device profile." } else { "Samples a second. A new rate restarts every plugin at it, keeping its sound." })
            }
            Which::Size => said("Smaller answers your playing sooner; larger is safer from dropouts."),
            Which::Capture => {
                let here = self.capture.as_ref();
                let fixed = here.is_some_and(|c| c.choices.len() == 1);
                said(if fixed { "Fixed by the device profile." } else { "How much of the last recording the device keeps in memory to capture from, Off or 10 to 120 seconds." })
            }
            Which::Usb => said("What a computer connected over USB records from this device: the main outputs as they play, or another pair of them."),
        });
        if let Some((w, why)) = &self.refusal {
            if *w == which {
                lines.push(head("Refused"));
                lines.extend(failed(why));
            }
        }
        if which != Which::Output && self.refusal.as_ref().is_some_and(|(w, _)| *w == Which::Output) {
            lines.push(head("Output refused"));
            lines.extend(failed(&self.refusal.as_ref().map(|r| r.1.clone()).unwrap_or_default()));
        }
        lines
    }

    fn message(&self) -> String {
        self.saying.clone()
    }

    fn press(&mut self, at: usize, c: &mut Ctx) {
        let Some(which) = self.shown().get(at).copied() else { return };
        if !self.enabled(which) {
            return;
        }
        let current = self.current(which);
        self.asking = Some(which);
        let title: String = match which {
            Which::Output => "Output".into(),
            Which::OutputMode => "Output mode".into(),
            Which::OutputMirror(port) => self.mirror_label(port),
            Which::Input => "Input".into(),
            Which::Rate => "Sample rate".into(),
            Which::Size => "Buffer size".into(),
            Which::Capture => "Capture buffer".into(),
            Which::Usb => "USB to computer".into(),
        };
        c.menu = Some((title, self.options(which).into_iter().enumerate().map(|(i, o)| menu::Item::ticked(o.as_str(), i, o == current)).collect()));
    }

    fn chosen(&mut self, id: usize, c: &mut Ctx) {
        if let Some(which) = self.asking.take() {
            // The one already open is not a change.
            if self.options(which).get(id).is_some_and(|o| *o == self.current(which)) {
                return;
            }
            if which == Which::OutputMode {
                let Some(&(mode, _)) = OUTPUT_MODES.get(id) else { return };
                self.set_output_mode(mode, c);
            } else if let Which::OutputMirror(port) = which {
                self.set_output_mirror(port, id == 1, c);
            } else if which == Which::Capture {
                let Some(seconds) = self.capture.as_ref().and_then(|cap| cap.choices.get(id)).map(|ch| ch.seconds) else { return };
                self.set_buffer(seconds, c);
            } else if which == Which::Usb {
                self.set_usb(id as u64 * 2, c);
            } else {
                self.apply(which, id, c);
            }
        }
    }

    fn status(&mut self, s: &Value, c: &mut Ctx) {
        if let Some(mode) = s["outputMode"].as_str() {
            self.output_mode = Some(mode.to_string());
        }
        let now = Seen { list: s["audioDeviceList"].as_u64().unwrap_or(0), device: s["audioDevice"].as_str().unwrap_or_default().into(), rate: s["sampleRate"].as_f64().unwrap_or(0.), size: s["bufferSize"].as_u64().unwrap_or(0) };
        // The status changed (devices came or went, or the device, its rate or size changed, here or elsewhere): read again.
        match &self.seen {
            None => self.seen = Some(now),
            Some(was) if *was != now && !self.busy => {
                let device_changed = was.device != now.device;
                self.seen = Some(now);
                self.list(c);
                if device_changed {
                    self.output_mirrors(c);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(devices: Option<Devices>) -> Audio {
        Audio { devices, ..Default::default() }
    }

    fn busy_audio(devices: Option<Devices>) -> Audio {
        Audio { devices, busy: true, ..Default::default() }
    }

    fn device(name: &str, rates: Vec<f64>, sizes: Vec<u32>) -> Device {
        Device { name: name.into(), rates, sizes }
    }

    #[test]
    fn hertz_from_a_rate() {
        assert_eq!(hertz(48000.), "48000 Hz");
        assert_eq!(hertz(44100.), "44100 Hz");
        assert_eq!(hertz(0.), "0 Hz");
    }

    #[test]
    fn hertz_rounds_a_fraction() {
        assert_eq!(hertz(44100.5), "44101 Hz");
        assert_eq!(hertz(44101.4), "44101 Hz");
    }

    #[test]
    fn samples_shows_ms_from_frames_and_rate() {
        assert_eq!(samples(128, 48000.), "128 samples (2.7 ms)");
        assert_eq!(samples(64, 48000.), "64 samples (1.3 ms)");
        assert_eq!(samples(0, 48000.), "0 samples (0.0 ms)");
    }

    #[test]
    fn samples_with_no_rate_or_a_bad_one_shows_no_ms() {
        assert_eq!(samples(128, 0.), "128 samples");
        assert_eq!(samples(128, -48000.), "128 samples");
    }

    #[test]
    fn from_json_reads_the_devices_reply() {
        let d = Devices::from_json(&json!({
            "outputs": [{"name": "Built-in", "sampleRates": [48000., 44100.], "bufferSizes": [128, 256]}],
            "inputs": [{"name": "Mic", "sampleRates": [], "bufferSizes": []}],
            "output": "Built-in", "input": "Mic",
            "sampleRate": 48000., "bufferSize": 128,
            "source": "user", "notice": "", "fixed": true,
        }));
        assert_eq!(d.outputs, vec![device("Built-in", vec![48000., 44100.], vec![128, 256])]);
        assert_eq!(d.inputs, vec![device("Mic", vec![], vec![])]);
        assert_eq!(d.output, "Built-in");
        assert_eq!(d.input, "Mic");
        assert_eq!(d.rate, 48000.);
        assert_eq!(d.size, 128);
        assert_eq!(d.source, "user");
        assert_eq!(d.notice, "");
        assert!(d.fixed);
    }

    #[test]
    fn from_json_tolerates_missing_and_wrong_typed_fields() {
        let d = Devices::from_json(&json!({
            "outputs": "not-a-list",
            "output": 5, "input": true,
            "sampleRate": "48000", "bufferSize": "128",
            "source": null, "notice": [], "fixed": "yes",
        }));
        assert_eq!(d, Devices::default());
    }

    #[test]
    fn from_json_of_an_empty_reply_is_default() {
        assert_eq!(Devices::from_json(&json!({})), Devices::default());
    }

    #[test]
    fn from_json_skips_a_device_with_no_list_shape() {
        let d = Devices::from_json(&json!({
            "outputs": [{"name": "Broken", "sampleRates": 48000, "bufferSizes": [256]}],
        }));
        assert_eq!(d.outputs, vec![device("Broken", vec![], vec![256])]);
    }

    #[test]
    fn open_finds_the_device_whose_name_is_the_output() {
        let d = Devices { outputs: vec![device("A", vec![], vec![]), device("B", vec![], vec![])], output: "B".into(), ..Default::default() };
        assert_eq!(d.open().map(|o| o.name.as_str()), Some("B"));
    }

    #[test]
    fn open_returns_none_when_nothing_is_named_or_named_is_absent() {
        assert_eq!(Devices::default().open(), None);
        let d = Devices { outputs: vec![device("A", vec![], vec![])], output: "Mia".into(), ..Default::default() };
        assert_eq!(d.open(), None);
    }

    #[test]
    fn shown_lists_the_input_row_only_where_inputs_came_back() {
        assert_eq!(audio(None).shown(), vec![Which::Output, Which::OutputMode, Which::Rate, Which::Size, Which::Capture]);
        let no_inputs = audio(Some(Devices { outputs: vec![device("A", vec![], vec![])], ..Default::default() }));
        assert_eq!(no_inputs.shown(), vec![Which::Output, Which::OutputMode, Which::Rate, Which::Size, Which::Capture]);
        let with_inputs = audio(Some(Devices { inputs: vec![device("Mic", vec![], vec![])], ..Default::default() }));
        assert_eq!(with_inputs.shown(), vec![Which::Output, Which::OutputMode, Which::Input, Which::Rate, Which::Size, Which::Capture]);
    }

    #[test]
    fn no_devices_means_no_options_and_reading() {
        let a = audio(None);
        assert_eq!(a.options(Which::Output), Vec::<String>::new());
        assert_eq!(a.current(Which::Output), "Reading...");
        assert_eq!(a.current(Which::Rate), "Reading...");
    }

    #[test]
    fn rate_options_come_from_the_open_device_only() {
        let d = Devices { outputs: vec![device("A", vec![48000., 44100.], vec![]), device("B", vec![96000.], vec![])], output: "B".into(), rate: 96000., ..Default::default() };
        let a = audio(Some(d));
        assert_eq!(a.options(Which::Rate), vec!["96000 Hz".to_string()]);
        assert_eq!(a.current(Which::Rate), "96000 Hz");
    }

    #[test]
    fn a_current_that_is_not_among_the_options_shows_a_dash() {
        let d = Devices { outputs: vec![device("A", vec![], vec![])], output: "A".into(), rate: 44000., size: 64, ..Default::default() };
        let a = audio(Some(d));
        assert_eq!(a.current(Which::Rate), "–");
        assert_eq!(a.current(Which::Size), "–");
    }

    #[test]
    fn capture_choices_read_their_memory_from_the_reply() {
        let c = Capture::from_json(&json!({
            "seconds": 30., "default": 30., "max": 120.,
            "choices": [
                {"seconds": 0., "memory": 0},
                {"seconds": 10., "memory": 3_932_160},
                {"seconds": 30., "memory": 11_796_480},
            ],
        }));
        assert_eq!(c.seconds, 30.);
        assert_eq!(c.memory(), 11_796_480, "the saved length's memory is found among the choices");
        assert_eq!(c.choices, vec![
            Choice { seconds: 0., memory: 0 },
            Choice { seconds: 10., memory: 3_932_160 },
            Choice { seconds: 30., memory: 11_796_480 },
        ]);
    }

    #[test]
    fn capture_missing_memory_is_read_as_none() {
        let c = Capture::from_json(&json!({
            "seconds": 0., "default": 30., "max": 120.,
            "choices": [{"seconds": 10.}, {"seconds": 30., "memory": "many"}],
        }));
        assert_eq!(c.choices, vec![Choice { seconds: 10., memory: 0 }, Choice { seconds: 30., memory: 0 }], "a choice with no readable memory is kept, at none");
        assert_eq!(c.memory(), 0, "a saved Off (or one not offered) costs no memory");
    }

    #[test]
    fn length_shows_the_memory_of_a_choice_and_off_plainly() {
        assert_eq!(length(30., 11_796_480), "30 s (11 MB)");
        assert_eq!(length(10., 3_932_160), "10 s (4 MB)");
        assert_eq!(length(0., 0), "Off", "Off has no memory to show");
    }

    #[test]
    fn length_under_a_megabyte_shows_kb() {
        assert_eq!(length(10., 500_000), "10 s (488 KB)");
    }

    #[test]
    fn capture_options_carry_the_memory_next_to_each_choice() {
        let c = Capture { seconds: 0., default: 30., max: 120., choices: vec![
            Choice { seconds: 0., memory: 0 },
            Choice { seconds: 10., memory: 3_932_160 },
        ] };
        let a = Audio { capture: Some(c), ..Default::default() };
        assert_eq!(a.options(Which::Capture), vec!["Off".to_string(), "10 s (4 MB)".to_string()]);
        assert_eq!(a.current(Which::Capture), "Off");
    }

    #[test]
    fn enabled_needs_a_choice_and_is_off_while_busy_or_the_output_is_fixed() {
        let one = audio(Some(Devices { outputs: vec![device("A", vec![], vec![])], ..Default::default() }));
        assert!(!one.enabled(Which::Output), "one output is no choice");
        let two = audio(Some(Devices { outputs: vec![device("A", vec![], vec![]), device("B", vec![], vec![])], ..Default::default() }));
        assert!(two.enabled(Which::Output));
        let fixed = audio(Some(Devices { fixed: true, outputs: vec![device("A", vec![], vec![]), device("B", vec![], vec![])], ..Default::default() }));
        assert!(!fixed.enabled(Which::Output), "a fixed device has no choice of output");
        let busy = busy_audio(Some(Devices { outputs: vec![device("A", vec![], vec![]), device("B", vec![], vec![])], ..Default::default() }));
        assert!(!busy.enabled(Which::Output), "busy rows cannot be changed");
    }

    #[test]
    fn output_mode_labels_and_options_match_protocol() {
        assert_eq!(output_mode_label("stereo"), "Stereo");
        assert_eq!(output_mode_label("mono-sum"), "Mono Sum (L+R)");
        assert_eq!(output_mode_label("left-only"), "Left Only (L → L+R)");
        assert_eq!(output_mode_label("unknown"), "Stereo");
        let a = Audio { output_mode: Some("mono-sum".into()), ..Default::default() };
        assert_eq!(a.options(Which::OutputMode), vec!["Stereo", "Mono Sum (L+R)", "Left Only (L → L+R)"]);
        assert_eq!(a.current(Which::OutputMode), "Mono Sum (L+R)");
        assert!(a.enabled(Which::OutputMode));
    }

    #[test]
    fn desktop_input_offers_off_first_and_sends_empty_string_while_fixed_omits_off() {
        let mut desktop = audio(Some(Devices {
            outputs: vec![device("Built-in", vec![48000.], vec![128])],
            inputs: vec![device("Mic", vec![], vec![])],
            output: "Built-in".into(),
            input: String::new(),
            fixed: false,
            ..Default::default()
        }));
        assert_eq!(desktop.options(Which::Input), vec!["Off", "Mic"]);
        assert_eq!(desktop.current(Which::Input), "Off");
        assert!(desktop.enabled(Which::Input), "single OS input plus Off is selectable");

        // Choosing "Mic" (index 1) sends {"input": "Mic"}.
        let mut ctx = Ctx::default();
        desktop.asking = Some(Which::Input);
        desktop.chosen(1, &mut ctx);
        assert_eq!(ctx.out.len(), 1);
        assert_eq!(ctx.out[0].call.method, "audio.set");
        assert_eq!(ctx.out[0].call.params, json!({"input": "Mic"}));

        // When "Mic" is active, choosing "Off" (index 0) sends {"input": ""}.
        desktop.busy = false;
        desktop.devices.as_mut().unwrap().input = "Mic".into();
        assert_eq!(desktop.current(Which::Input), "Mic");
        let mut ctx = Ctx::default();
        desktop.asking = Some(Which::Input);
        desktop.chosen(0, &mut ctx);
        assert_eq!(ctx.out.len(), 1);
        assert_eq!(ctx.out[0].call.method, "audio.set");
        assert_eq!(ctx.out[0].call.params, json!({"input": ""}));

        // Fixed device (e.g. FANTOM-07) does NOT include "Off" in Input choices.
        let fixed = audio(Some(Devices {
            outputs: vec![device("FANTOM-07", vec![48000.], vec![128])],
            inputs: vec![device("FANTOM-07", vec![], vec![])],
            output: "FANTOM-07".into(),
            input: "FANTOM-07".into(),
            fixed: true,
            ..Default::default()
        }));
        assert_eq!(fixed.options(Which::Input), vec!["FANTOM-07"]);
        assert_eq!(fixed.current(Which::Input), "FANTOM-07");
        assert!(!fixed.enabled(Which::Input));
    }

    #[test]
    fn output_mirror_rows_appear_only_with_multiple_outputs_and_send_rpc() {
        let mut a = Audio::default();
        let mut ctx = Ctx::default();
        // Single output port: no mirror row shown.
        a.reply(
            Step::OutputMirrors,
            Ok(json!({"mirrors": [], "ports": [{"id": 0, "name": "Main", "channels": 2, "mode": "main"}]})),
            &mut ctx,
        );
        assert!(!a.shown().iter().any(|w| matches!(w, Which::OutputMirror(_))));

        // Multiple output ports: shows one row per extra output with Independent / Mirror Main.
        a.reply(
            Step::OutputMirrors,
            Ok(json!({
                "mirrors": [2],
                "ports": [
                    {"id": 0, "name": "Main", "channels": 2, "mode": "main"},
                    {"id": 1, "name": "Sub", "channels": 2, "mode": "independent"},
                    {"id": 2, "name": "Aux", "channels": 2, "mode": "mirrorMain"}
                ]
            })),
            &mut ctx,
        );
        assert!(a.shown().contains(&Which::OutputMirror(1)));
        assert!(a.shown().contains(&Which::OutputMirror(2)));
        assert_eq!(a.current(Which::OutputMirror(1)), "Independent");
        assert_eq!(a.current(Which::OutputMirror(2)), "Mirror Main");
        assert_eq!(a.options(Which::OutputMirror(1)), vec!["Independent", "Mirror Main"]);

        // Pressing "Sub output" row opens the menu and choosing "Mirror Main" sends audio.outputMirrors.
        let sub_row = a.shown().iter().position(|w| *w == Which::OutputMirror(1)).unwrap();
        a.press(sub_row, &mut ctx);
        let (title, items) = ctx.menu.take().expect("mirror menu");
        assert_eq!(title, "Sub output");
        assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Independent", "Mirror Main"]);
        a.chosen(1, &mut ctx);
        assert_eq!(ctx.out.len(), 1);
        assert_eq!(ctx.out[0].call.method, "audio.outputMirrors");
        assert_eq!(ctx.out[0].call.params, json!({"port": 1, "mode": "mirrorMain"}));

        // Reply updates the row to "Mirror Main".
        a.reply(
            Step::SetOutputMirror(1),
            Ok(json!({
                "accepted": true,
                "mirrors": [1, 2],
                "ports": [
                    {"id": 0, "name": "Main", "channels": 2, "mode": "main"},
                    {"id": 1, "name": "Sub", "channels": 2, "mode": "mirrorMain"},
                    {"id": 2, "name": "Aux", "channels": 2, "mode": "mirrorMain"}
                ]
            })),
            &mut ctx,
        );
        assert_eq!(a.current(Which::OutputMirror(1)), "Mirror Main");
    }
}
