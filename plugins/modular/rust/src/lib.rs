// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn Modular: chillbeast's Modular instrument engine (plugins/modular/upstream), ported from C++ and JUCE to
//! Rust on the Oscairn plugin crate, with the C++ plugin's id, parameters, presets and saved state (#451).
//!
//! Notes, pitch bend, mod wheel, pressure and the sustain pedal reach the engine at their sample: the block is
//! rendered in pieces between events. The parameters are the eight macros and the level, and a stepped Preset that
//! loads one of the 22 factory patches on the main thread. The state is the C++ plugin's text: a header line, the
//! parameter values, the preset, then the patch as JUCE's XML.
//!
//! The engine evaluates modulation on a 16-sample grid that starts again at every render call, so the output depends
//! slightly on where blocks and events fall, as the C++ does.
pub mod engine;
pub mod modules;
pub mod patch;
pub mod tree;

use engine::Engine;
use oscairn_plugin::clap_sys::events::{CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_TRANSPORT_HAS_TEMPO};
use oscairn_plugin::clap_sys::ext::params::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_STEPPED};
use oscairn_plugin::clap_sys::plugin_features::{CLAP_PLUGIN_FEATURE_INSTRUMENT, CLAP_PLUGIN_FEATURE_STEREO, CLAP_PLUGIN_FEATURE_SYNTHESIZER};
use oscairn_plugin::{AudioPort, Block, Descriptor, Event, Hint, Host, NotePort, Param, Params, Plugin, Status};
use tree::Tree;

/// The Preset parameter's id, as the C++ plugin numbered it.
pub const PRESET: u32 = 100;
const NUM_ENGINE_PARAMS: u32 = 9;
const BEND_SEMITONES: f32 = 2.0;
const STATE_HEADER: &str = "oscairn-modular-1";
/// The largest state read, as the C++ plugin.
const MAX_STATE: usize = 8 << 20;
/// A block quieter than this (-120 dB) with no voice lets the plugin sleep: an effect's tail has died away.
const QUIET: f32 = 1.0e-6;

const fn engine_param(id: u32, name: &'static str, default: f64) -> Param {
    Param { flags: CLAP_PARAM_IS_AUTOMATABLE, ..Param::new(id, name, 0.0, 1.0, default) }
}

const PARAMS: &[Param] = &[
    engine_param(0, "Macro 1", 0.0),
    engine_param(1, "Macro 2", 0.0),
    engine_param(2, "Macro 3", 0.0),
    engine_param(3, "Macro 4", 0.0),
    engine_param(4, "Macro 5", 0.0),
    engine_param(5, "Macro 6", 0.0),
    engine_param(6, "Macro 7", 0.0),
    engine_param(7, "Macro 8", 0.0),
    engine_param(8, "Level", 0.7f32 as f64), // the C++ engine's float default
    Param {
        id: PRESET,
        name: "Preset",
        module: "",
        min: 0.0,
        max: (patch::PRESETS.len() - 1) as f64,
        default: 0.0,
        flags: CLAP_PARAM_IS_STEPPED,
        unit: "",
        labels: &[],
        hint: Hint::NONE,
        tab: 0,
        icons: &[],
    },
];

pub struct Modular {
    host: Host,
    engine: Engine,
    /// The patch as saved: the tree of the last preset or state (main thread).
    patch: Tree,
    /// A preset chosen on the audio thread, built on the main thread.
    pending: Option<i32>,
    sustained: [bool; 128],
    sustain: bool,
    /// Frames of quiet left before the effects' delay lines are empty.
    tail_left: usize,
}

fn preset_index(value: f64) -> i32 {
    (value.round() as i32).clamp(0, patch::PRESETS.len() as i32 - 1)
}

impl Modular {
    fn off(&mut self, key: i32) {
        if !(0..128).contains(&key) {
            return;
        }
        if self.sustain {
            self.sustained[key as usize] = true;
        } else {
            self.engine.note_off(key);
        }
    }

    fn all_off(&mut self) {
        self.engine.all_notes_off();
        self.sustained = [false; 128];
    }

    fn midi(&mut self, data: [u8; 3]) {
        let (status, a, b) = (data[0] & 0xf0, i32::from(data[1] & 0x7f), data[2] & 0x7f);
        let unit = |x: u8| f32::from(x) / 127.0;
        match status {
            0xa0 => self.engine.aftertouch(a, unit(b)),
            0xd0 => self.engine.channel_pressure(unit(a as u8)),
            0xe0 => self.engine.pitch_bend(((i32::from(b) << 7 | a) as f32 - 8192.0) / 8192.0 * BEND_SEMITONES),
            0xb0 if a == 1 => self.engine.mod_wheel(unit(b)),
            0xb0 if a == 64 => {
                self.sustain = b >= 64;
                if !self.sustain {
                    for k in 0..128 {
                        if self.sustained[k] {
                            self.sustained[k] = false;
                            self.engine.note_off(k as i32);
                        }
                    }
                }
            }
            0xb0 if a == 120 || a == 123 => {
                self.all_off();
                self.sustain = false;
            }
            _ => {}
        }
    }

    /// The state as the C++ plugin wrote it.
    fn write_state(&self, params: &Params, out: &mut Vec<u8>) {
        let mut text = format!("{STATE_HEADER}\n");
        for p in &PARAMS[..NUM_ENGINE_PARAMS as usize] {
            text.push_str(&format!("{:.17} ", params.get(p.id)));
        }
        text.push_str(&format!("{}\n", params.get(PRESET) as i32));
        text.push_str(&self.patch.to_xml());
        out.extend_from_slice(text.as_bytes());
    }

    fn read_state(&mut self, bytes: &[u8], params: &Params) -> Result<(), String> {
        if bytes.len() > MAX_STATE {
            return Err("state too large".into());
        }
        // A JUCE string ends at its first NUL.
        let bytes = &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())];
        let text = String::from_utf8_lossy(bytes);
        let lines = lines(&text);
        if lines.len() < 3 || lines[0] != STATE_HEADER {
            return Err("not a Modular state".into());
        }
        let numbers: Vec<&str> = lines[1].split(' ').filter(|s| !s.is_empty()).collect();
        if numbers.len() != NUM_ENGINE_PARAMS as usize + 1 {
            return Err("a Modular state's values are damaged".into());
        }
        let patch = tree::from_xml(&lines[2..].join("\n")).filter(|t| t.kind == "MODULAR_PATCH" && patch::within_limits(t)).ok_or("a Modular state's patch is damaged")?;
        let mut values = [0.0; NUM_ENGINE_PARAMS as usize];
        for (i, v) in values.iter_mut().enumerate() {
            *v = tree::double_value(numbers[i]);
            if !v.is_finite() || *v < PARAMS[i].min || *v > PARAMS[i].max {
                return Err("a Modular state's value is out of range".into());
            }
        }
        for (i, v) in values.iter().enumerate() {
            params.set_exact(i as u32, *v);
            self.engine.set_param(i, *v as f32);
        }
        params.set_exact(PRESET, f64::from(tree::int_value(numbers[NUM_ENGINE_PARAMS as usize]).clamp(0, patch::PRESETS.len() as i32 - 1)));
        self.engine.set_patch(&patch);
        self.patch = patch;
        self.pending = None; // a preset chosen before this state must not replace it
        Ok(())
    }
}

/// `StringArray::addLines`: split at CR LF, CR or LF; a text ending in a new line has an empty last line.
fn lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    if text.is_empty() {
        return out;
    }
    let b = text.as_bytes();
    let (mut start, mut i) = (0, 0);
    loop {
        if i == b.len() {
            out.push(&text[start..]);
            return out;
        }
        match b[i] {
            b'\n' => {
                out.push(&text[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                out.push(&text[start..i]);
                i += if b.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                start = i;
            }
            _ => i += 1,
        }
    }
}

impl Plugin for Modular {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.modular",
        name: c"Oscairn Modular",
        vendor: c"Oscairn",
        version: c"0.1.1",
        description: c"A patchable modular synth by chillbeast",
        url: c"https://github.com/oscairn/oscairn",
        features: &[CLAP_PLUGIN_FEATURE_INSTRUMENT, CLAP_PLUGIN_FEATURE_SYNTHESIZER, CLAP_PLUGIN_FEATURE_STEREO],
    };
    const PARAMS: &'static [Param] = PARAMS;
    const DYNAMIC_PARAM_INFO: bool = false;
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort { name: "Output", channels: 2 }];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];

    fn new(host: Host) -> Self {
        let patch = patch::create_preset(0);
        Modular { host, engine: Engine::new(&patch), patch, pending: None, sustained: [false; 128], sustain: false, tail_left: 0 }
    }

    fn accepts_rate(rate: f64) -> bool {
        rate.is_finite() && (8000.0..=768_000.0).contains(&rate)
    }

    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.engine.prepare(rate);
    }

    fn reset(&mut self) {
        self.engine.reset();
        self.sustained = [false; 128];
        self.sustain = false;
    }

    fn begin_block(&mut self, block: &mut Block) {
        if let Some(t) = block.transport() {
            if t.flags & CLAP_TRANSPORT_HAS_TEMPO != 0 {
                self.engine.set_tempo(t.tempo);
            }
        }
    }

    fn event(&mut self, event: &Event, block: &mut Block) {
        match *event {
            Event::NoteOn { note, velocity } if (0..128).contains(&note.key) => {
                self.sustained[note.key as usize] = false;
                self.engine.note_on(i32::from(note.key), velocity as f32);
            }
            Event::NoteOff { note, .. } => self.off(i32::from(note.key)),
            Event::Choke(note) => {
                if note.key < 0 {
                    self.all_off();
                } else if note.key < 128 {
                    self.sustained[note.key as usize] = false;
                    self.engine.note_off(i32::from(note.key));
                }
            }
            Event::Expression { note, kind, value } if kind == CLAP_NOTE_EXPRESSION_PRESSURE => {
                if (0..128).contains(&note.key) {
                    self.engine.aftertouch(i32::from(note.key), value as f32);
                } else {
                    self.engine.channel_pressure(value as f32);
                }
            }
            // The C++ took a parameter value whatever note it was addressed to; a value that is not a number is not one.
            Event::Param { id, value, note } if value.is_finite() => {
                if note != oscairn_plugin::Note::ANY {
                    block.params().set(id, value);
                }
                if id < NUM_ENGINE_PARAMS {
                    self.engine.set_param(id as usize, block.param(id) as f32);
                } else if id == PRESET {
                    let index = preset_index(value);
                    block.params().set_exact(PRESET, f64::from(index)); // an index, as the C++ kept it (-0.3 is 0, not -0)
                    self.pending = Some(index);
                    self.host.request_callback(); // a patch changes on the main thread
                }
            }
            Event::Midi { data, .. } => self.midi(data),
            _ => {}
        }
    }

    fn buffers_ok(&self, block: &Block) -> bool {
        block.output_has_channel(0, 0) && block.output_has_channel(0, 1)
    }

    fn render(&mut self, block: &mut Block) {
        let Some([l, r]) = block.outputs::<2>(0) else { return };
        self.engine.process(l, r);
        let peak = l.iter().chain(r.iter()).fold(0f32, |m, x| m.max(x.abs()));
        // An echo can follow a silence as long as a delay line; wait that long after the last sound.
        if self.engine.busy() || peak > QUIET {
            self.tail_left = self.engine.effect_tail();
        } else {
            self.tail_left = self.tail_left.saturating_sub(l.len());
        }
    }

    fn status(&self, _input_silent: bool) -> Status {
        if self.pending.is_some() || self.engine.busy() || self.tail_left > 0 {
            Status::Continue
        } else {
            Status::Sleep
        }
    }

    fn on_main_thread(&mut self) {
        if let Some(index) = self.pending.take() {
            self.patch = patch::create_preset(index);
            self.engine.set_patch(&self.patch);
        }
    }

    fn save_state(&self, params: &Params, out: &mut Vec<u8>) -> bool {
        self.write_state(params, out);
        true
    }

    fn load_foreign(&mut self, bytes: &[u8], params: &Params) -> Result<(), String> {
        self.read_state(bytes, params)
    }

    fn value_to_text(id: u32, value: f64) -> Result<String, ()> {
        if !value.is_finite() {
            return Err(());
        }
        if id < NUM_ENGINE_PARAMS {
            return Ok(format!("{value:.2}"));
        }
        if id == PRESET {
            return Ok(patch::PRESETS[preset_index(value) as usize].0.to_owned());
        }
        Err(())
    }

    fn text_to_value(id: u32, text: &str) -> Result<f64, ()> {
        if id == PRESET {
            return patch::PRESETS.iter().position(|(name, _)| *name == text).map(|i| i as f64).ok_or(());
        }
        let p = PARAMS.iter().find(|p| p.id == id && id < NUM_ENGINE_PARAMS).ok_or(())?;
        let v: f64 = text.trim_start().parse().map_err(|_| ())?;
        if !v.is_finite() || v < p.min || v > p.max {
            return Err(());
        }
        Ok(v)
    }
}

oscairn_plugin::entry!(Modular);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_as_juce_splits_them() {
        assert_eq!(lines("a\r\nb\rc\nd"), ["a", "b", "c", "d"]);
        assert_eq!(lines("a\r\n"), ["a", ""]);
        assert!(lines("").is_empty());
    }

    #[test]
    fn the_readme_documents_every_parameter_and_patch() {
        let readme = include_str!("../../README.md");
        let number = |v: f64| format!("{}", (v * 1e6).round() / 1e6); // 0.7f32 is 0.7
        let row = |ids: &str, name: &str, p: &Param| {
            let stepped = if p.flags & CLAP_PARAM_IS_STEPPED != 0 { ", stepped" } else { "" };
            format!("| {ids} | {name} | {}–{}{stepped} | {} |", number(p.min), number(p.max), number(p.default))
        };
        // The macros are one row: alike but for their names.
        let macros = &PARAMS[..8];
        for (k, p) in macros.iter().enumerate() {
            assert_eq!((p.id, p.name, p.min, p.max, p.default, p.flags), (k as u32, &*format!("Macro {}", k + 1), 0.0, 1.0, 0.0, macros[0].flags));
        }
        let mut rows = vec![row("0–7", "Macro 1 … Macro 8", &macros[0])];
        rows.extend(PARAMS[8..].iter().map(|p| row(&p.id.to_string(), p.name, p)));
        let documented: Vec<&str> = readme.lines().filter(|l| l.starts_with("| ") && l.as_bytes()[2].is_ascii_digit()).collect();
        assert_eq!(documented.len(), rows.len(), "{documented:#?}");
        for (line, row) in documented.iter().zip(&rows) {
            assert!(line.starts_with(row.as_str()), "README has\n{line}\nnot\n{row}");
        }
        let names: Vec<&str> = patch::PRESETS.iter().map(|(name, _)| *name).collect();
        let text = readme.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(text.contains(&format!("Factory patches, by Preset value from 0: {}.", names.join(", "))), "README's patch names");
    }

    #[test]
    fn midi_velocity_is_the_float_quotient() {
        // The SDK divides in double; the C++ divided in float. Every 7-bit value lands on the same float.
        for b in 0..128u8 {
            assert_eq!((f64::from(b) / 127.0) as f32, f32::from(b) / 127.0, "{b}");
        }
    }
}
