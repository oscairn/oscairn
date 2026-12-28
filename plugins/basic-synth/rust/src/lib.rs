// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Oscairn Basic Synth, ported from plugins/basic-synth/basic_synth.cpp to the Rust SDK (issue #452).
// The plugin is a polyphonic CLAP instrument: each voice is a band-limited saw, detuned saw pair or
// square with a pitch LFO, through a two-pole low-pass filter whose cutoff follows the amplitude
// envelope. The Engine in sound-contexts-plugin.hpp and the voice-budget order in
// voice-budget-plugin.hpp are ported alongside the Synth itself; its sounds are the SDK's contexts
// (oscairn.sound-contexts draft 5, oscairn.sound-snapshots with ring-out, one sound saved alone), its
// factory presets are listed through CLAP preset discovery and prepared as sounds, and a sound on a bus
// the host has not activated (clap.audio-ports-activation) plays into main. Its clap.state is the
// C++ build's text snapshot of every sound.
use oscairn_plugin::clap_sys::events::{CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_NOTE_EXPRESSION_VOLUME};
use oscairn_plugin::clap_sys::ext::params::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_ENUM, CLAP_PARAM_IS_MODULATABLE, CLAP_PARAM_IS_STEPPED};
use oscairn_plugin::sys::{
    oscairn_field, oscairn_role, oscairn_voice_budget_least, oscairn_widget, OSCAIRN_VOICE_BUDGET_LEGATO, OSCAIRN_VOICE_BUDGET_MONO,
    OSCAIRN_VOICE_BUDGET_SELECTED,
};
use oscairn_plugin::contexts::{Change, Contexts, Playing, Snapshot, Sound, SoundContexts, Sounds};
use oscairn_plugin::{
    Asset, AudioPort, Block, Declarations, Descriptor, Event, Host, Listing, Note, NotePort, Param, Params, Plugin, PresetLocation,
    Presets, SoundParameter, Status, VoiceContext, VoiceImportance, VoiceNote,
};
use std::cell::RefCell;
use std::sync::Arc;
use std::ffi::{c_char, CStr};

const CONTEXTS: usize = 8;
const VOICES: usize = 128;
const PI: f64 = 3.14159265358979323846;
const STATE_VERSION_TEXT: &[u8] = b"oscairn-synth-2";
const MAX_STATE_BYTES: usize = 16384;
const WHEEL_RATE: f64 = 5.0;
const WHEEL_DEPTH: f64 = 50.0;
const PRESSURE_CUTOFF: f64 = 6000.0;

extern "C" {
    fn strtod(nptr: *const c_char, endptr: *mut *mut c_char) -> f64;
}
#[cfg(target_os = "macos")]
extern "C" {
    fn __error() -> *mut i32;
}

// basic_synth.cpp's parameters table, in id order (id is the table index + 1).
const MAX: [f64; 14] = [1.0, 1.0, 1.0, 2.0, 50.0, 40.0, 200.0, 8.0, 24.0, 1.0, 2.0, 2.0, 1.0, 2.0];
const DEFAULTS: [f64; 14] = [1.0, 1.0, 0.5, 0.0, 7.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.002, 0.25, 0.35, 0.12];
const STEPPED: [bool; 14] = [false, false, false, true, false, false, false, true, false, true, false, false, false, false];
const UNITS: [&str; 14] = ["%", "%", "%", "", "cents", "Hz", "cents", "", "semitones", "", "s", "s", "%", "s"];
const OSCILLATORS: [&str; 3] = ["Saw", "Detuned saws", "Square"];
const WHEEL_TARGETS: [&str; 2] = ["Vibrato", "Off"];

// Factory presets, inside the plugin: each sets these parameters (id, value) over the defaults.
struct FactoryPreset {
    name: &'static str,
    key: &'static str,
    values: &'static [(u32, f64)],
}
const FACTORY_PRESETS: [FactoryPreset; 5] = [
    FactoryPreset { name: "Warm", key: "warm", values: &[(1, 0.15), (2, 0.7), (3, 0.5)] },
    FactoryPreset { name: "Bright", key: "bright", values: &[(1, 0.9), (2, 0.7), (3, 0.5)] },
    FactoryPreset { name: "Pressure swell", key: "pressure-swell", values: &[(1, 0.05), (2, 0.7), (3, 1.0)] },
    FactoryPreset { name: "Detuned saws", key: "detuned-saws", values: &[(1, 0.65), (2, 0.5), (3, 0.5), (4, 1.0), (5, 7.0)] },
    FactoryPreset { name: "Square vibrato", key: "square-vibrato", values: &[(1, 0.8), (2, 0.4), (3, 0.5), (4, 2.0), (6, 18.0), (7, 70.0)] },
];

pub struct Factory;
impl Presets for Factory {
    const ID: &'static CStr = c"org.oscairn.basic-synth.presets";
    const NAME: &'static CStr = c"Basic Synth presets";
    const VENDOR: &'static CStr = c"Oscairn";
    const PLUGIN_ID: &'static CStr = c"org.oscairn.basic-synth";
    fn declare(to: &mut Declarations) {
        to.inside("Factory");
    }
    fn list(location: PresetLocation, to: &mut Listing) {
        if location == PresetLocation::Plugin {
            for p in &FACTORY_PRESETS {
                if !to.add(p.name, Some(p.key)) {
                    return;
                }
            }
        }
    }
}

const KNOB: u32 = oscairn_widget::OSCAIRN_WIDGET_KNOB;
const BUTTONS: u32 = oscairn_widget::OSCAIRN_WIDGET_BUTTONS;
const LIST: u32 = oscairn_widget::OSCAIRN_WIDGET_LIST;
const ROLE_NONE: u32 = oscairn_role::OSCAIRN_ROLE_NONE;
const ROLE_CUTOFF: u32 = oscairn_role::OSCAIRN_ROLE_CUTOFF;
const ROLE_LEVEL: u32 = oscairn_role::OSCAIRN_ROLE_LEVEL;
const ROLE_OUTPUT_BUS: u32 = oscairn_role::OSCAIRN_ROLE_OUTPUT_BUS;
const ROLE_ATTACK: u32 = oscairn_role::OSCAIRN_ROLE_ATTACK;
const ROLE_DECAY: u32 = oscairn_role::OSCAIRN_ROLE_DECAY;
const ROLE_SUSTAIN: u32 = oscairn_role::OSCAIRN_ROLE_SUSTAIN;
const ROLE_RELEASE: u32 = oscairn_role::OSCAIRN_ROLE_RELEASE;
const FIELD_ATTACK: u32 = oscairn_field::OSCAIRN_FIELD_ATTACK;
const FIELD_DECAY: u32 = oscairn_field::OSCAIRN_FIELD_DECAY;
const FIELD_SUSTAIN: u32 = oscairn_field::OSCAIRN_FIELD_SUSTAIN;
const FIELD_RELEASE: u32 = oscairn_field::OSCAIRN_FIELD_RELEASE;

const AUTO: u32 = CLAP_PARAM_IS_AUTOMATABLE;
const _: u32 = AUTO;
const AUTO_MOD: u32 = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_MODULATABLE;
const AUTO_STEP: u32 = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM;

// basic_synth.cpp's parameters table: names, maxima, initials, units, widget, priority, group,
// role, module, field. Ids 11-14 are the Envelope module's ADSR fields (view 1).
const PARAMS: &[Param] = &[
    Param::new(1, "Brightness", 0.0, 1.0, 1.0)
        .unit("%")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(1)
        .role(ROLE_CUTOFF)
        .view(0, 0, 0),
    Param::new(2, "Level", 0.0, 1.0, 1.0)
        .unit("%")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(2)
        .role(ROLE_LEVEL)
        .view(0, 0, 0),
    Param::new(3, "Pressure", 0.0, 1.0, 0.5)
        .unit("%")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(5)
        .role(ROLE_NONE)
        .view(0, 0, 0),
    Param::new(4, "Oscillator", 0.0, 2.0, 0.0)
        .unit("")
        .labels(&OSCILLATORS)
        .widget(BUTTONS)
        .priority(3)
        .role(ROLE_NONE)
        .view(0, 0, 0),
    Param::new(5, "Detune", 0.0, 50.0, 7.0)
        .unit("cents")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(4)
        .role(ROLE_NONE)
        .view(0, 0, 0),
    Param::new(6, "Pitch LFO rate", 0.0, 40.0, 0.0)
        .unit("Hz")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(6)
        .group(1)
        .role(ROLE_NONE)
        .view(0, 0, 0),
    Param::new(7, "Pitch LFO depth", 0.0, 200.0, 0.0)
        .unit("cents")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(7)
        .group(1)
        .role(ROLE_NONE)
        .view(0, 0, 0),
    Param::new(8, "Output bus", 0.0, 8.0, 0.0)
        .unit("")
        .flags(AUTO_STEP)
        .widget(LIST)
        .priority(0)
        .role(ROLE_OUTPUT_BUS)
        .view(0, 0, 0),
    Param::new(9, "Pitch bend range", 0.0, 24.0, 2.0)
        .unit("semitones")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(0)
        .role(ROLE_NONE)
        .view(0, 0, 0),
    Param::new(10, "Mod wheel", 0.0, 1.0, 0.0)
        .unit("")
        .labels(&WHEEL_TARGETS)
        .widget(BUTTONS)
        .priority(0)
        .role(ROLE_NONE)
        .view(0, 0, 0),
    Param::new(11, "Attack", 0.0, 2.0, 0.002)
        .unit("s")
        .module("Envelope")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(0)
        .group(2)
        .role(ROLE_ATTACK)
        .view(1, FIELD_ATTACK, 0),
    Param::new(12, "Decay", 0.0, 2.0, 0.25)
        .unit("s")
        .module("Envelope")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(0)
        .group(2)
        .role(ROLE_DECAY)
        .view(1, FIELD_DECAY, 0),
    Param::new(13, "Sustain", 0.0, 1.0, 0.35)
        .unit("%")
        .module("Envelope")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(0)
        .group(2)
        .role(ROLE_SUSTAIN)
        .view(1, FIELD_SUSTAIN, 0),
    Param::new(14, "Release", 0.0, 2.0, 0.12)
        .unit("s")
        .module("Envelope")
        .flags(AUTO_MOD)
        .widget(KNOB)
        .priority(0)
        .group(2)
        .role(ROLE_RELEASE)
        .view(1, FIELD_RELEASE, 0),
];

// basic_synth.cpp's audioPortsGet: nine stereo ports, the first Main.
const BUS_1: AudioPort = AudioPort { name: "Sound bus 1", channels: 2 };
const BUS_2: AudioPort = AudioPort { name: "Sound bus 2", channels: 2 };
const BUS_3: AudioPort = AudioPort { name: "Sound bus 3", channels: 2 };
const BUS_4: AudioPort = AudioPort { name: "Sound bus 4", channels: 2 };
const BUS_5: AudioPort = AudioPort { name: "Sound bus 5", channels: 2 };
const BUS_6: AudioPort = AudioPort { name: "Sound bus 6", channels: 2 };
const BUS_7: AudioPort = AudioPort { name: "Sound bus 7", channels: 2 };
const BUS_8: AudioPort = AudioPort { name: "Sound bus 8", channels: 2 };

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Attack,
    Decay,
    Release,
}

#[derive(Clone, Copy)]
struct Voice {
    active: bool,
    held: bool,
    context: u32,
    note_id: i32,
    key: i16,
    channel: i16,
    velocity: f64,
    pressure: f64,
    volume: f64,
    bend: f64,
    mod_wheel: f64,
    choke_left: u32,
    choke_length: u32,
    started: u64,
    pedaled: bool,
    started_at: i64,
    output_bus: u32,
    stage: Stage,
    phase: f64,
    phase2: f64,
    lfo_phase: f64,
    increment: f64,
    level: f64,
    low1: f64,
    low2: f64,
}

// sound-contexts-plugin.hpp's VoiceBase default member initializers, plus Synth's Voice.
const FREE_VOICE: Voice = Voice {
    active: false,
    held: false,
    context: 0,
    note_id: -1,
    key: 0,
    channel: 0,
    velocity: 0.0,
    pressure: 0.0,
    volume: 1.0,
    bend: 0.0,
    mod_wheel: 0.0,
    choke_left: 0,
    choke_length: 0,
    started: 0,
    pedaled: false,
    started_at: -1,
    output_bus: 0,
    stage: Stage::Attack,
    phase: 0.0,
    phase2: 0.0,
    lfo_phase: 0.0,
    increment: 0.0,
    level: 0.0,
    low1: 0.0,
    low2: 0.0,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Patch {
    values: [f64; 14],
    modulation: [f64; 14],
}

const DEFAULT_PATCH: Patch = Patch { values: DEFAULTS, modulation: [0.0; 14] };

impl Default for Patch {
    fn default() -> Patch {
        DEFAULT_PATCH
    }
}

/// The sounds as the host prepares them on the main thread (basic_synth.cpp's prepare, readPreset, readPatch
/// and patchValues).
pub struct SynthSounds(Arc<Contexts<Patch>>);

impl Sounds for SynthSounds {
    type Patch = Patch;
    fn contexts(&self) -> &Contexts<Patch> {
        &self.0
    }
    fn build(&self, values: &[SoundParameter], text: Option<&str>, base: Option<&Asset>) -> Result<Patch, String> {
        if text.is_some() || base.is_some() {
            return Err("the Basic Synth has no patch text".into());
        }
        if values.len() > DEFAULTS.len() {
            return Err("too many parameters".into());
        }
        let mut patch = DEFAULT_PATCH;
        let mut seen = [false; 14];
        for v in values {
            let i = (v.id as usize).wrapping_sub(1);
            if i >= DEFAULTS.len() || seen[i] || !v.value.is_finite() {
                return Err("unknown or repeated parameter".into());
            }
            if v.value < 0.0 || v.value > MAX[i] || (STEPPED[i] && v.value != v.value.round()) {
                return Err("parameter value out of range".into());
            }
            seen[i] = true;
            patch.values[i] = v.value;
        }
        Ok(patch)
    }
    fn preset(&self, location: PresetLocation, key: Option<&str>) -> Result<Patch, String> {
        let preset = FACTORY_PRESETS.iter().find(|p| location == PresetLocation::Plugin && key == Some(p.key)).ok_or("no such preset")?;
        let mut patch = DEFAULT_PATCH;
        for &(id, value) in preset.values {
            patch.values[id as usize - 1] = value;
        }
        Ok(patch)
    }
    fn read_snapshot(&self, bytes: &[u8]) -> Result<Snapshot<Patch>, String> {
        parse_snapshot(bytes)
    }
    fn values(&self, patch: &Patch, out: &mut [SoundParameter]) -> usize {
        for (i, o) in out.iter_mut().take(DEFAULTS.len()).enumerate() {
            *o = SoundParameter { id: i as u32 + 1, value: patch.values[i] };
        }
        DEFAULTS.len()
    }
}

#[derive(Clone, Copy)]
struct Limits {
    limit: u32,
    contexts: [VoiceContext; 16],
    count: u32,
}

const EMPTY_CONTEXT_SETTING: VoiceContext =
    VoiceContext { context: 0, limit: 0, reserve: 0, priority: 0, flags: 0 };
const EMPTY_LIMITS: Limits = Limits { limit: 0, contexts: [EMPTY_CONTEXT_SETTING; 16], count: 0 };

impl Limits {
    fn set(&mut self, voices: u32, list: &[VoiceContext]) {
        self.limit = voices;
        self.count = list.len().min(16) as u32;
        for i in 0..self.count as usize {
            self.contexts[i] = list[i];
        }
    }
    fn of(&self, id: u32, selected: bool) -> VoiceContext {
        let mut found: Option<VoiceContext> = None;
        for i in 0..self.count as usize {
            let c = self.contexts[i];
            if c.context == id && id != OSCAIRN_VOICE_BUDGET_SELECTED {
                return c;
            }
            if selected && c.context == OSCAIRN_VOICE_BUDGET_SELECTED {
                found = Some(c);
            }
        }
        if let Some(c) = found {
            return c;
        }
        VoiceContext { context: id, limit: 0, reserve: 0, priority: 0, flags: 0 }
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    context: u32,
    selected: bool,
    held: bool,
    ending: bool,
    mono: bool,
    loudness: f64,
    age: u64,
    pedaled: bool,
    age_ms: f64,
    weight: f32,
}

const ZERO_CANDIDATE: Candidate = Candidate {
    context: 0,
    selected: false,
    held: false,
    ending: false,
    mono: false,
    loudness: 0.0,
    age: 0,
    pedaled: false,
    age_ms: -1.0,
    weight: 1.0,
};

const STRUCK_MS: f64 = 50.0;
const INAUDIBLE_DB: f64 = -60.0;
const AGED_DB_PER_SECOND: f64 = 1.0;
const AGED_SECONDS_MOST: f64 = 10.0;

fn level_db(gain: f64) -> f32 {
    if gain > 1e-6 {
        let db = 20.0 * gain.log10();
        db.clamp(-120.0, 24.0) as f32
    } else {
        -120.0
    }
}

impl Candidate {
    fn struck(&self) -> bool {
        self.age_ms >= 0.0 && self.age_ms < STRUCK_MS
    }
    fn tier(&self) -> u8 {
        if !self.struck() && level_db(self.loudness) < INAUDIBLE_DB as f32 {
            return 0;
        }
        if self.held {
            2
        } else if self.pedaled {
            1
        } else {
            0
        }
    }
    fn audibility(&self) -> f64 {
        level_db(self.loudness) as f64
            - if self.age_ms > 0.0 { (self.age_ms / 1000.0 * AGED_DB_PER_SECOND).min(AGED_SECONDS_MOST * AGED_DB_PER_SECOND) } else { 0.0 }
    }
    fn before(&self, b: &Candidate) -> bool {
        let ta = self.tier();
        let tb = b.tier();
        if ta != tb {
            return ta < tb;
        }
        if self.struck() != b.struck() {
            return b.struck();
        }
        let xa = self.audibility();
        let xb = b.audibility();
        if xa != xb {
            xa < xb
        } else {
            self.age < b.age
        }
    }
}

struct HeldCount {
    held: [(u32, u32); 64],
    contexts: usize,
}

impl HeldCount {
    fn new(candidates: &[Option<Candidate>; VOICES]) -> HeldCount {
        let mut h = HeldCount { held: [(0, 0); 64], contexts: 0 };
        for c in candidates.iter().flatten() {
            if c.held && !c.ending {
                h.inc(c.context);
            }
        }
        h
    }
    fn slot(&mut self, context: u32) -> &mut u32 {
        for i in 0..self.contexts {
            if self.held[i].0 == context {
                return &mut self.held[i].1;
            }
        }
        if self.contexts == self.held.len() {
            return &mut self.held[self.held.len() - 1].1;
        }
        self.held[self.contexts].0 = context;
        self.held[self.contexts].1 = 0;
        self.contexts += 1;
        &mut self.held[self.contexts - 1].1
    }
    fn inc(&mut self, context: u32) {
        *self.slot(context) += 1;
    }
    fn of(&mut self, context: u32) -> u32 {
        *self.slot(context)
    }
}

fn kept(c: &Candidate, limits: &Limits, held: &mut HeldCount, incoming: u32) -> bool {
    let settings = limits.of(c.context, c.selected);
    if c.held && (c.mono || (u32::from(settings.flags) & (OSCAIRN_VOICE_BUDGET_MONO | OSCAIRN_VOICE_BUDGET_LEGATO)) != 0) {
        return true;
    }
    c.held && c.context != incoming && held.of(c.context) <= settings.reserve
}

fn victim(candidates: &[Option<Candidate>; VOICES], limits: &Limits, incoming: u32, only: u32) -> i32 {
    let mut held = HeldCount::new(candidates);
    let mut best = -1i32;
    let mut chosen: Option<Candidate> = None;
    let mut best_other = 0i32;
    let mut best_priority = 0u8;
    for i in 0..VOICES {
        let Some(c) = candidates[i] else { continue };
        if c.ending || (only != OSCAIRN_VOICE_BUDGET_SELECTED && c.context != only) || kept(&c, limits, &mut held, incoming) {
            continue;
        }
        let settings = limits.of(c.context, c.selected);
        let other = i32::from(incoming != OSCAIRN_VOICE_BUDGET_SELECTED && c.context != incoming);
        let tier = c.tier();
        let better = match &chosen {
            None => true,
            Some(ch) => {
                let best_tier = ch.tier();
                if tier != best_tier {
                    tier < best_tier
                } else if other != best_other {
                    other < best_other
                } else if settings.priority != best_priority {
                    settings.priority < best_priority
                } else {
                    c.before(ch)
                }
            }
        };
        if better {
            best = i as i32;
            chosen = Some(c);
            best_other = other;
            best_priority = settings.priority;
        }
    }
    best
}

#[derive(Clone, Copy)]
struct Ranked {
    c: Candidate,
    index: usize,
    tier: u8,
    struck: bool,
    db: f32,
    audibility: f64,
}

const ZERO_RANKED: Ranked =
    Ranked { c: ZERO_CANDIDATE, index: 0, tier: 0, struck: false, db: -120.0, audibility: 0.0 };

impl Ranked {
    fn before(&self, b: &Ranked) -> bool {
        if self.tier != b.tier {
            return self.tier < b.tier;
        }
        if self.struck != b.struck {
            return b.struck;
        }
        if self.audibility != b.audibility {
            self.audibility < b.audibility
        } else {
            self.c.age < b.c.age
        }
    }
}

#[derive(Clone, Copy)]
struct ImportanceList {
    out: VoiceImportance,
    least: [Ranked; 16],
}

const ZERO_LEAST: oscairn_voice_budget_least =
    oscairn_voice_budget_least { tier: 0, flags: 0, age_ms: 0, level_db: 0.0, weight: 0.0 };
const EMPTY_IMPORTANCE_LIST: ImportanceList = ImportanceList {
    out: VoiceImportance { context: 0, voices: 0, count: 0, weight: 0.0, least: [ZERO_LEAST; 16] },
    least: [ZERO_RANKED; 16],
};

struct Importance {
    lists: [ImportanceList; CONTEXTS],
    count: u32,
    truncated: bool,
}

impl Importance {
    fn new() -> Importance {
        Importance { lists: [EMPTY_IMPORTANCE_LIST; CONTEXTS], count: 0, truncated: false }
    }
    fn find(&mut self, context: u32) -> Option<usize> {
        for i in 0..self.count as usize {
            if self.lists[i].out.context == context {
                return Some(i);
            }
        }
        if self.count as usize == CONTEXTS {
            return None;
        }
        let i = self.count as usize;
        self.count += 1;
        self.lists[i].out = VoiceImportance::default();
        self.lists[i].out.context = context;
        self.lists[i].least = [ZERO_RANKED; 16];
        Some(i)
    }
    fn list(&mut self, candidates: &[Option<Candidate>; VOICES], limits: &Limits) {
        self.count = 0;
        self.truncated = false;
        let mut held = HeldCount::new(candidates);
        for i in 0..VOICES {
            let Some(c) = candidates[i] else { continue };
            if c.ending {
                continue;
            }
            let Some(li) = self.find(c.context) else {
                self.truncated = true;
                continue;
            };
            let l = &mut self.lists[li];
            l.out.voices += 1;
            l.out.weight += if c.weight > 0.0 { c.weight } else { 1.0 };
            if kept(&c, limits, &mut held, OSCAIRN_VOICE_BUDGET_SELECTED) {
                continue;
            }
            let mut r = Ranked { c, index: i, tier: 0, struck: false, db: -120.0, audibility: 0.0 };
            r.db = level_db(c.loudness);
            r.struck = c.struck();
            r.tier = if !r.struck && r.db < INAUDIBLE_DB as f32 {
                0
            } else if c.held {
                2
            } else if c.pedaled {
                1
            } else {
                0
            };
            r.audibility = r.db as f64
                - if c.age_ms > 0.0 {
                    (c.age_ms / 1000.0 * AGED_DB_PER_SECOND).min(AGED_SECONDS_MOST * AGED_DB_PER_SECOND)
                } else {
                    0.0
                };
            let n = l.out.count as usize;
            if n == 16 && !r.before(&l.least[n - 1]) {
                continue;
            }
            let mut at = if n < 16 { n } else { n - 1 };
            while at > 0 && r.before(&l.least[at - 1]) {
                l.least[at] = l.least[at - 1];
                at -= 1;
            }
            l.least[at] = r;
            if n < 16 {
                l.out.count = (n + 1) as u16;
            }
        }
        for k in 0..self.count as usize {
            let context = self.lists[k].out.context;
            let selected = self.lists[k].least[0].c.selected;
            let settings = limits.of(context, selected);
            let h = held.of(context);
            let spare = if h > settings.reserve { h - settings.reserve } else { 0 };
            let mut n = 0usize;
            let mut held_listed = 0u32;
            let old_count = self.lists[k].out.count as usize;
            for i in 0..old_count {
                let keep = if !self.lists[k].least[i].c.held {
                    true
                } else {
                    let within = held_listed < spare;
                    held_listed += 1;
                    within
                };
                if keep {
                    self.lists[k].least[n] = self.lists[k].least[i];
                    n += 1;
                }
            }
            self.lists[k].out.count = n as u16;
            for i in 0..n {
                let r = self.lists[k].least[i];
                let age_ms = if r.c.age_ms >= 0.0 { r.c.age_ms.min(65535.0) as u16 } else { 0 };
                self.lists[k].out.least[i] = oscairn_voice_budget_least {
                    tier: r.tier,
                    flags: if r.struck { 1 } else { 0 },
                    age_ms,
                    level_db: r.db,
                    weight: if r.c.weight > 0.0 { r.c.weight } else { 1.0 },
                };
            }
        }
    }
    fn next(&mut self, candidates: &[Option<Candidate>; VOICES], limits: &Limits, only: u32) -> i32 {
        let mut held = HeldCount::new(candidates);
        let mut best: Option<Ranked> = None;
        let mut best_priority = 0u8;
        for k in 0..self.count as usize {
            let l = &self.lists[k];
            if only != OSCAIRN_VOICE_BUDGET_SELECTED && l.out.context != only {
                continue;
            }
            for e in 0..l.out.count as usize {
                let r = l.least[e];
                let Some(c) = candidates.get(r.index).copied().flatten() else { continue };
                if c.ending
                    || c.age != r.c.age
                    || c.context != r.c.context
                    || kept(&c, limits, &mut held, OSCAIRN_VOICE_BUDGET_SELECTED)
                {
                    continue;
                }
                let priority = limits.of(c.context, c.selected).priority;
                let better = match &best {
                    None => true,
                    Some(b) => {
                        if r.tier != b.tier {
                            r.tier < b.tier
                        } else if priority != best_priority {
                            priority < best_priority
                        } else {
                            r.before(b)
                        }
                    }
                };
                if better {
                    best = Some(r);
                    best_priority = priority;
                }
                break;
            }
        }
        match best {
            Some(b) => b.index as i32,
            None => victim(candidates, limits, OSCAIRN_VOICE_BUDGET_SELECTED, only),
        }
    }
    fn write(&mut self, out: &mut [VoiceImportance]) -> usize {
        let n = self.count as usize;
        let n = if out.is_empty() { 0 } else { n.min(out.len()) };
        for i in 0..n {
            out[i] = self.lists[i].out;
        }
        if n < self.count as usize {
            self.truncated = true;
        }
        n
    }
}

fn poly_blep(t: f64, dt: f64) -> f64 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

fn follow(value: f64, target: f64, control_glide: f64) -> f64 {
    if (target - value).abs() < 1e-9 {
        target
    } else {
        value + (target - value) * control_glide
    }
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_space(&mut self) {
        while self.pos < self.data.len() && is_space(self.data[self.pos]) {
            self.pos += 1;
        }
    }
    fn token(&mut self) -> Option<&'a [u8]> {
        self.skip_space();
        if self.pos >= self.data.len() {
            return None;
        }
        let start = self.pos;
        while self.pos < self.data.len() && !is_space(self.data[self.pos]) {
            self.pos += 1;
        }
        Some(&self.data[start..self.pos])
    }
    fn unsigned(&mut self, max: u32) -> Option<u32> {
        let tok = self.token()?;
        let tok = tok.strip_prefix(b"+").unwrap_or(tok);
        if tok.is_empty() || !tok.iter().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut value = 0u64;
        for &b in tok {
            value = value.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
            if value > u64::from(max) {
                return None;
            }
        }
        Some(value as u32)
    }
    fn quoted_name(&mut self) -> Option<Vec<u8>> {
        self.skip_space();
        if self.data.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut name = Vec::new();
        loop {
            let &b = self.data.get(self.pos)?;
            self.pos += 1;
            if b == b'"' {
                break;
            }
            if b == b'\\' {
                let &escaped = self.data.get(self.pos)?;
                self.pos += 1;
                name.push(escaped);
            } else {
                name.push(b);
            }
        }
        if name.len() > 63 || name.contains(&0) {
            return None;
        }
        Some(name)
    }
    fn line_tokens(&mut self) -> Option<Vec<&'a [u8]>> {
        let start = self.pos;
        while self.pos < self.data.len() && self.data[self.pos] != b'\n' {
            self.pos += 1;
        }
        let line = &self.data[start..self.pos];
        if self.pos < self.data.len() {
            self.pos += 1;
        }
        let mut tokens = Vec::new();
        let mut i = 0;
        while i < line.len() {
            while i < line.len() && is_space(line[i]) {
                i += 1;
            }
            if i >= line.len() {
                break;
            }
            let s = i;
            while i < line.len() && !is_space(line[i]) {
                i += 1;
            }
            tokens.push(&line[s..i]);
        }
        Some(tokens)
    }
}

// basic_synth.cpp's readPatch reads each value with `std::istringstream >> double`. On macOS
// libc++ accepts hex floats through strtod and refuses a conversion that set errno (ERANGE on
// overflow or underflow); Rust's parser refuses hex and accepts underflow, so match libc++ there.
// On Linux libstdc++ stops before the `x` of a hex token (the line then fails) and accepts
// underflow, which Rust's parser already matches.
#[cfg(target_os = "macos")]
fn parse_state_number(token: &[u8]) -> Option<f64> {
    let text = std::ffi::CString::new(token).ok()?;
    let mut end = std::ptr::null_mut();
    // SAFETY: text is a live NUL-terminated C string and end is a valid out pointer.
    let value = unsafe {
        *__error() = 0;
        strtod(text.as_ptr(), &mut end)
    };
    // SAFETY: __error returns this thread's errno.
    if end != text.as_ptr().wrapping_add(text.as_bytes().len()).cast_mut() || unsafe { *__error() } != 0 || !value.is_finite() {
        return None;
    }
    Some(value)
}

#[cfg(not(target_os = "macos"))]
fn parse_state_number(token: &[u8]) -> Option<f64> {
    let text = std::str::from_utf8(token).ok()?;
    let value: f64 = text.parse().ok()?;
    value.is_finite().then_some(value)
}

fn parse_snapshot(data: &[u8]) -> Result<Snapshot<Patch>, String> {
    if data.len() > MAX_STATE_BYTES {
        return Err("state too large".into());
    }
    let mut p = Parser { data, pos: 0 };
    let version = p.token().ok_or_else(|| "state has no version".to_string())?;
    if version != STATE_VERSION_TEXT {
        return Err("not an Oscairn Basic Synth snapshot".into());
    }
    let mut snap = Snapshot { sounds: (0..CONTEXTS).map(|_| None).collect(), selection: [0; 16] };
    for slot in 0..CONTEXTS {
        let used = p.unsigned(1).ok_or_else(|| "bad sound line".to_string())?;
        if used == 0 {
            continue;
        }
        let name = p.quoted_name().ok_or_else(|| "bad sound name".to_string())?;
        let name = String::from_utf8(name).map_err(|_| "bad sound name".to_string())?;
        let mut patch = DEFAULT_PATCH;
        let tokens = p.line_tokens().ok_or_else(|| "bad patch line".to_string())?;
        if tokens.len() != 14 && tokens.len() != 10 {
            return Err("wrong number of patch values".into());
        }
        for (i, tok) in tokens.iter().enumerate() {
            let value = parse_state_number(tok).ok_or_else(|| "bad patch value".to_string())?;
            if !value.is_finite() || value < 0.0 || value > MAX[i] || (STEPPED[i] && value != value.round()) {
                return Err("patch value out of range".into());
            }
            patch.values[i] = value;
        }
        snap.sounds[slot] = Some(Sound { name, patch });
    }
    if snap.sounds[0].is_none() {
        return Err("Default sound missing".into());
    }
    for ch in 0..16 {
        let slot = p.unsigned((CONTEXTS - 1) as u32).ok_or_else(|| "bad channel selection".to_string())?;
        if snap.sounds[slot as usize].is_none() {
            return Err("channel selects an unused sound".into());
        }
        snap.selection[ch] = slot as usize;
    }
    p.skip_space();
    if p.pos != data.len() {
        return Err("state has bytes past its end".into());
    }
    Ok(snap)
}

// std::ostream's defaultfloat with setprecision(17), i.e. printf("%.17g").
fn fmt_g17(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let s = format!("{:.16e}", x);
    let (neg, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.as_str()),
    };
    let (mantissa, exponent) = s.split_once('e').unwrap_or((s, "0"));
    let exp: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let trimmed = digits.trim_end_matches('0');
    let digits = if trimmed.is_empty() { "0" } else { trimmed };
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if exp < -4 || exp >= 17 {
        out.push(digits.as_bytes()[0] as char);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        if exp >= 0 {
            out.push('+');
        } else {
            out.push('-');
        }
        let ae = exp.abs();
        if ae < 10 {
            out.push('0');
        }
        out.push_str(&ae.to_string());
    } else if exp >= 0 {
        let ip = (exp + 1) as usize;
        if digits.len() <= ip {
            out.push_str(digits);
            for _ in digits.len()..ip {
                out.push('0');
            }
        } else {
            out.push_str(&digits[..ip]);
            out.push('.');
            out.push_str(&digits[ip..]);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(-exp - 1) {
            out.push('0');
        }
        out.push_str(digits);
    }
    out
}

fn write_quoted(out: &mut Vec<u8>, name: &[u8]) {
    out.push(b'"');
    for &b in name {
        if b == b'"' || b == b'\\' {
            out.push(b'\\');
        }
        out.push(b);
    }
    out.push(b'"');
}

// Every slot's sound, or None, and the slot each channel plays.
type Saved = [Option<(String, Patch)>; CONTEXTS];

fn write_snapshot(sounds: &Saved, selected: &[usize; 16], out: &mut Vec<u8>) {
    out.extend_from_slice(STATE_VERSION_TEXT);
    out.push(b'\n');
    for sound in sounds {
        if let Some((name, patch)) = sound {
            out.extend_from_slice(b"1 ");
            write_quoted(out, name.as_bytes());
            for v in patch.values {
                out.push(b' ');
                out.extend_from_slice(fmt_g17(v).as_bytes());
            }
        } else {
            out.push(b'0');
        }
        out.push(b'\n');
    }
    for slot in selected {
        out.extend_from_slice(slot.to_string().as_bytes());
        out.push(b' ');
    }
    out.push(b'\n');
}

pub struct BasicSynth {
    sample_rate: f64,
    voices: [Voice; VOICES],
    notes_started: u64,
    sounds: Arc<SynthSounds>,
    playing: Playing<Patch>,
    slot_voices: [u32; CONTEXTS], // each slot's sounding voices
    sustain_down: [bool; 16],
    channel_bend: [f64; 16],
    channel_mod_wheel: [f64; 16],
    fading: [bool; CONTEXTS], // choked by ChokeRetiring, ringing out through the fading pair until its voices end
    choke_frames: u32,
    voice_limits: Limits,
    importance_report: RefCell<Importance>,
    voice_rate: f64,
    event_time: u32,
    steady_known: bool,
    steady_base: i64,
    control_glide: f64,
}

impl BasicSynth {
    fn set_sample_rate(&mut self, rate: f64) {
        self.choke_frames = if rate > 0.0 {
            ((rate * 0.003 + 0.5) as u32).max(1)
        } else {
            144
        };
        if rate > 0.0 {
            self.voice_rate = rate;
        }
        self.control_glide =
            if rate > 0.0 { 1.0 - (-1.0 / (rate * 0.005)).exp() } else { 1.0 - (-1.0_f64 / 240.0).exp() };
    }

    fn finish_voice(&mut self, index: usize) -> Option<Note> {
        if !self.voices[index].active {
            return None;
        }
        let v = self.voices[index];
        let note = Note { id: v.note_id, port: 0, channel: v.channel, key: v.key };
        self.voices[index].active = false;
        let ctx = v.context as usize;
        if self.slot_voices[ctx] > 0 {
            self.slot_voices[ctx] -= 1;
            if self.slot_voices[ctx] == 0 {
                self.fading[ctx] = false;
            }
        }
        self.playing.voice_ended(ctx);
        Some(note)
    }

    fn reset_voices(&mut self) {
        for i in 0..VOICES {
            let _ = self.finish_voice(i);
        }
        self.sustain_down = [false; 16];
        self.channel_bend = [0.0; 16];
        self.channel_mod_wheel = [0.0; 16];
    }

    fn amplitude(v: &Voice, offset: u32) -> f64 {
        if v.choke_length == 0 {
            v.volume
        } else if v.choke_left > offset {
            v.volume * f64::from(v.choke_left - offset) / f64::from(v.choke_length)
        } else {
            0.0
        }
    }

    fn loudness(&self, v: &Voice) -> f64 {
        v.level * v.velocity * Self::amplitude(v, 0)
    }

    fn sounding(&self, slot: Option<usize>) -> u32 {
        let mut n = 0;
        for v in &self.voices {
            if v.active && v.choke_length == 0 && slot.is_none_or(|s| v.context as usize == s) {
                n += 1;
            }
        }
        n
    }

    fn candidate(&self, v: &Voice) -> Candidate {
        let slot = v.context as usize;
        let age_ms = if !self.steady_known || v.started_at < 0 {
            -1.0
        } else {
            (self.steady_base + i64::from(self.event_time) - v.started_at) as f64 * 1000.0 / self.voice_rate
        };
        Candidate {
            context: self.playing.id(slot),
            selected: self.playing.is_selected(slot),
            held: v.held,
            ending: v.choke_length != 0,
            mono: false,
            loudness: self.loudness(v),
            age: v.started,
            pedaled: v.pedaled,
            age_ms,
            weight: 1.0,
        }
    }

    fn candidates(&self) -> [Option<Candidate>; VOICES] {
        let mut out = [None; VOICES];
        for i in 0..VOICES {
            if self.voices[i].active {
                out[i] = Some(self.candidate(&self.voices[i]));
            }
        }
        out
    }

    fn voice_victim(&self, incoming: u32, only: u32) -> i32 {
        let candidates = self.candidates();
        victim(&candidates, &self.voice_limits, incoming, only)
    }

    fn listed_victim(&mut self, only: u32) -> i32 {
        let candidates = self.candidates();
        let limits = self.voice_limits;
        self.importance_report.borrow_mut().next(&candidates, &limits, only)
    }

    fn fade_out(&mut self, i: i32) {
        if i < 0 {
            return;
        }
        let v = &mut self.voices[i as usize];
        v.held = false;
        if v.choke_length == 0 {
            v.choke_length = self.choke_frames;
            v.choke_left = self.choke_frames;
        }
    }

    fn release_voice(&mut self, index: usize) {
        self.voices[index].pedaled = false;
        self.voices[index].stage = Stage::Release;
    }

    fn keep_within_limits(&mut self) {
        for slot in 0..CONTEXTS {
            let selected = self.playing.is_selected(slot);
            if !selected && self.slot_voices[slot] == 0 {
                continue;
            }
            let id = self.playing.id(slot);
            let settings = self.voice_limits.of(id, selected);
            while settings.limit != 0 && self.sounding(Some(slot)) > settings.limit {
                let i = self.listed_victim(id);
                if i < 0 {
                    break;
                }
                self.fade_out(i);
            }
        }
        while self.voice_limits.limit != 0 && self.sounding(None) > self.voice_limits.limit {
            let i = self.listed_victim(OSCAIRN_VOICE_BUDGET_SELECTED);
            if i < 0 {
                break;
            }
            self.fade_out(i);
        }
    }

    // basic_synth.cpp's selectedGlobally: a sound every channel plays sets the parameters, and the host hears it.
    fn selected_globally(&mut self, slot: usize, block: &mut Block) {
        let values = self.playing.patch(slot).map_or(DEFAULTS, |p| p.values);
        for (i, &value) in values.iter().enumerate() {
            let _ = block.send(&Event::Param { id: i as u32 + 1, value, note: Note::ANY }, 0);
        }
    }

    // The Engine's applySelections: the selections and chokes the main thread queued.
    fn apply_selections(&mut self, block: &mut Block) {
        while let Some(change) = self.playing.next_change() {
            match change {
                Change::ChokeRetiring => {
                    // Every retiring sound, before the selections queued after the request: its voices fade out.
                    for v in &mut self.voices {
                        if v.active && !self.playing.is_selected(v.context as usize) {
                            self.fading[v.context as usize] = true;
                            v.held = false;
                            if v.choke_length == 0 {
                                v.choke_length = self.choke_frames;
                                v.choke_left = self.choke_frames;
                            }
                        }
                    }
                }
                Change::Selected { slot, channel: None } => self.selected_globally(slot, block),
                Change::Selected { .. } => {}
            }
        }
    }

    fn note_on(&mut self, note: Note, velocity: f64, block: &mut Block) {
        if note.port != 0 || note.channel < 0 || note.channel > 15 || note.key < 0 || note.key > 127 {
            return;
        }
        let slot = self.playing.slot(note.channel as usize);
        let id = self.playing.id(slot);
        let settings = self.voice_limits.of(id, self.playing.is_selected(slot));
        if settings.limit != 0 && self.sounding(Some(slot)) >= settings.limit {
            let i = self.voice_victim(id, id);
            self.fade_out(i);
        }
        if self.voice_limits.limit != 0 && self.sounding(None) >= self.voice_limits.limit {
            let i = self.voice_victim(id, OSCAIRN_VOICE_BUDGET_SELECTED);
            self.fade_out(i);
        }
        let mut chosen: Option<usize> = None;
        for i in 0..VOICES {
            if !self.voices[i].active {
                chosen = Some(i);
                break;
            }
        }
        if chosen.is_none() {
            let mut fading_voice: Option<usize> = None;
            for i in 0..VOICES {
                if self.voices[i].choke_length != 0
                    && fading_voice.is_none_or(|j| self.voices[i].choke_left < self.voices[j].choke_left)
                {
                    fading_voice = Some(i);
                }
            }
            if fading_voice.is_none() {
                let i = self.voice_victim(id, OSCAIRN_VOICE_BUDGET_SELECTED);
                if i >= 0 {
                    fading_voice = Some(i as usize);
                }
            }
            if fading_voice.is_none() {
                let mut i = 0usize;
                for j in 0..VOICES {
                    if self.voices[j].started < self.voices[i].started {
                        i = j;
                    }
                }
                fading_voice = Some(i);
            }
            let index = fading_voice.unwrap_or(0);
            if let Some(note) = self.finish_voice(index) {
                block.note_end(note, 0);
            }
            chosen = Some(index);
        }
        let index = chosen.unwrap_or(0);
        self.notes_started = self.notes_started.wrapping_add(1);
        let started = self.notes_started;
        let started_at = if self.steady_known { self.steady_base + i64::from(self.event_time) } else { -1 };
        let channel = note.channel as usize;
        let output_bus = self.playing.patch(slot).map_or(0.0, |p| p.values[7]) as u32;
        self.voices[index] = FREE_VOICE;
        let v = &mut self.voices[index];
        v.active = true;
        v.held = true;
        v.key = note.key;
        v.channel = note.channel;
        v.note_id = note.id;
        v.context = slot as u32;
        v.velocity = velocity.clamp(0.0, 1.0);
        v.started = started;
        v.started_at = started_at;
        v.bend = self.channel_bend[channel];
        v.mod_wheel = self.channel_mod_wheel[channel];
        v.increment = 440.0 * 2.0_f64.powf((f64::from(note.key) - 69.0) / 12.0) / self.sample_rate;
        v.output_bus = output_bus;
        self.playing.voice_started(channel);
        self.slot_voices[slot] += 1;
    }

    fn matches(v: &Voice, id: i32, key: i16, channel: i16) -> bool {
        v.active && (id < 0 || v.note_id == id) && (key < 0 || v.key == key) && (channel < 0 || v.channel == channel)
    }

    fn note_off(&mut self, note: Note, choke: bool, midi: bool) {
        if note.port > 0 {
            return;
        }
        let fifo = midi && !choke && note.id < 0 && note.key >= 0 && note.channel >= 0;
        let mut oldest: Option<usize> = None;
        for i in 0..VOICES {
            if Self::matches(&self.voices[i], note.id, note.key, note.channel) && (choke || self.voices[i].held) {
                if fifo {
                    if oldest.is_none_or(|j| self.voices[i].started < self.voices[j].started) {
                        oldest = Some(i);
                    }
                    continue;
                }
                self.voices[i].held = false;
                if choke {
                    if self.voices[i].choke_length == 0 {
                        self.voices[i].choke_length = self.choke_frames;
                        self.voices[i].choke_left = self.choke_frames;
                    }
                } else if note.key < 0 || !self.sustain_down[self.voices[i].channel as usize] {
                    self.release_voice(i);
                } else {
                    self.voices[i].pedaled = true;
                }
            }
        }
        if let Some(i) = oldest {
            self.voices[i].held = false;
            if !self.sustain_down[self.voices[i].channel as usize] {
                self.release_voice(i);
            } else {
                self.voices[i].pedaled = true;
            }
        }
        if note.key < 0 {
            for i in 0..VOICES {
                if Self::matches(&self.voices[i], note.id, note.key, note.channel) {
                    self.release_voice(i);
                }
            }
        }
    }

    fn apply_expression(&mut self, note: Note, kind: i32, value: f64) {
        if note.port > 0 {
            return;
        }
        if kind == CLAP_NOTE_EXPRESSION_PRESSURE {
            for v in &mut self.voices {
                if Self::matches(v, note.id, note.key, note.channel) {
                    v.pressure = value.clamp(0.0, 1.0);
                }
            }
        } else if kind == CLAP_NOTE_EXPRESSION_VOLUME {
            for v in &mut self.voices {
                if Self::matches(v, note.id, note.key, note.channel) {
                    v.volume = value.clamp(0.0, 4.0);
                }
            }
        }
    }

    fn apply_midi(&mut self, port: u16, data: [u8; 3]) {
        if port != 0 {
            return;
        }
        let channel = i16::from(data[0] & 15);
        let kind = data[0] & 0xf0;
        if kind == 0x90 || kind == 0x80 {
            // The SDK delivers MIDI note on/off as Event::NoteOn/NoteOff; this path is kept for
            // parity with the C++ handler, without a block to push NOTE_END into.
            return;
        }
        if kind == 0xa0 || kind == 0xd0 {
            let note = Note {
                id: -1,
                port: 0,
                channel,
                key: if kind == 0xa0 { i16::from(data[1]) } else { -1 },
            };
            let value = f64::from(if kind == 0xa0 { data[2] } else { data[1] }) / 127.0;
            self.apply_expression(note, CLAP_NOTE_EXPRESSION_PRESSURE, value);
            return;
        }
        if kind == 0xe0 {
            let value = ((i32::from(data[2] & 127) << 7) | i32::from(data[1] & 127)) - 8192;
            self.channel_bend[channel as usize] = f64::from(value) / if value > 0 { 8191.0 } else { 8192.0 };
            return;
        }
        if kind != 0xb0 {
            return;
        }
        let ch = channel as usize;
        if data[1] == 1 {
            self.channel_mod_wheel[ch] = f64::from(data[2] & 127) / 127.0;
        } else if data[1] == 64 {
            self.sustain_down[ch] = data[2] >= 64;
            if !self.sustain_down[ch] {
                for i in 0..VOICES {
                    if self.voices[i].active && self.voices[i].channel == channel && !self.voices[i].held {
                        self.release_voice(i);
                    }
                }
            }
        } else if data[1] == 120 || data[1] == 123 {
            let note = Note { id: -1, port: 0, channel, key: -1 };
            self.note_off(note, data[1] == 120, false);
        }
    }

    fn apply_param_value(&mut self, id: u32, value: f64, note: Note, block: &Block) {
        if note.id >= 0 || note.key >= 0 || note.port > 0 {
            return;
        }
        if !(1..=14).contains(&id) || note.channel < -1 || note.channel > 15 || !value.is_finite() {
            return;
        }
        let index = (id - 1) as usize;
        let mut v = if value < 0.0 {
            0.0
        } else if value > MAX[index] {
            MAX[index]
        } else {
            value
        };
        if STEPPED[index] {
            v = v.round();
        }
        let _ = block.params().set(id, v);
        let mut changed = [false; CONTEXTS];
        for ch in 0..16 {
            if note.channel < 0 || note.channel == ch as i16 {
                let slot = self.playing.slot(ch);
                if !changed[slot] {
                    changed[slot] = true;
                    if let Some(p) = self.playing.patch_mut(slot) {
                        p.values[index] = v;
                    }
                }
            }
        }
    }

    fn apply_param_mod(&mut self, id: u32, amount: f64, note: Note) {
        if note.id >= 0 || note.key >= 0 || note.port > 0 {
            return;
        }
        if !(1..=14).contains(&id) || note.channel < -1 || note.channel > 15 || !amount.is_finite() {
            return;
        }
        let index = (id - 1) as usize;
        if STEPPED[index] {
            return;
        }
        let mut changed = [false; CONTEXTS];
        for ch in 0..16 {
            if note.channel < 0 || note.channel == ch as i16 {
                let slot = self.playing.slot(ch);
                if !changed[slot] {
                    changed[slot] = true;
                    if let Some(p) = self.playing.patch_mut(slot) {
                        p.modulation[index] = amount;
                    }
                }
            }
        }
    }

    fn event(&mut self, event: &Event, block: &mut Block) {
        let flush = block.output_ports() == 0;
        if !flush {
            self.event_time = block.offset();
        }
        match *event {
            Event::Param { id, value, note } => self.apply_param_value(id, value, note, block),
            Event::Modulation { id, amount, note } => self.apply_param_mod(id, amount, note),
            _ if flush => {}
            Event::NoteOn { note, velocity } => self.note_on(note, velocity, block),
            Event::NoteOff { note, .. } => self.note_off(note, false, false),
            Event::Choke(note) => self.note_off(note, true, false),
            Event::Expression { note, kind, value } => self.apply_expression(note, kind, value),
            Event::Midi { port, data } => self.apply_midi(port, data),
            _ => {}
        }
    }

    fn render(&mut self, block: &mut Block) {
        let frames = block.frames();
        self.event_time = block.offset();
        if frames == 0 {
            return;
        }
        let offset = block.offset();
        let rate = self.sample_rate;
        let mut settings = [[0.0f64; 14]; CONTEXTS];
        let mut detune = [1.0f64; CONTEXTS];
        let mut attack_step = [2.0f64; CONTEXTS];
        let mut decay_coefficient = [0.0f64; CONTEXTS];
        let mut sustain = [0.0f64; CONTEXTS];
        let mut release_coefficient = [0.0f64; CONTEXTS];
        let mut copied = [false; CONTEXTS];
        for i in 0..VOICES {
            let v = self.voices[i];
            if v.active && !copied[v.context as usize] {
                let ctx = v.context as usize;
                copied[ctx] = true;
                let patch = self.playing.patch(ctx).copied().unwrap_or(DEFAULT_PATCH);
                for p in 0..14 {
                    let sum = patch.values[p] + patch.modulation[p];
                    settings[ctx][p] = sum.clamp(0.0, MAX[p]);
                }
                let e = &settings[ctx];
                detune[ctx] = if e[3] == 1.0 { 2.0_f64.powf(e[4] / 1200.0) } else { 1.0 };
                attack_step[ctx] = if e[10] > 0.0 { 1.0 / (e[10] * rate) } else { 2.0 };
                decay_coefficient[ctx] = if e[11] > 0.0 { (-1.0 / (e[11] * rate)).exp() } else { 0.0 };
                sustain[ctx] = e[12];
                release_coefficient[ctx] = if e[13] > 0.0 { (-1.0 / (e[13] * rate)).exp() } else { 0.0 };
            }
        }
        // Each bus, or main where the host has not activated it; the sounds no channel plays ring out.
        let mut bus_to = [0usize; 9];
        for (bus, to) in bus_to.iter_mut().enumerate().skip(1) {
            *to = if block.output_routed(bus) { bus } else { 0 };
        }
        let mut retiring = [false; CONTEXTS];
        for (slot, r) in retiring.iter_mut().enumerate() {
            *r = copied[slot] && !self.playing.is_selected(slot);
        }
        let ring_fading = self.fading;
        let mut pending = [(0u32, Note::ANY); VOICES];
        let mut pending_n = 0usize;
        let channel_bend = self.channel_bend;
        let channel_mod_wheel = self.channel_mod_wheel;
        let control_glide = self.control_glide;
        for si in 0..frames {
            let absolute = offset + si as u32;
            self.event_time = absolute;
            let mut mix = [[0.0f64; 9]; CONTEXTS];
            let mut levels = [0.0f64; CONTEXTS];
            for vi in 0..VOICES {
                if !self.voices[vi].active {
                    continue;
                }
                let ctx = self.voices[vi].context as usize;
                let mut finished_release = false;
                {
                    let v = &mut self.voices[vi];
                    match v.stage {
                        Stage::Attack => {
                            v.level += attack_step[ctx];
                            if v.level >= 1.0 {
                                v.level = 1.0;
                                v.stage = Stage::Decay;
                            }
                        }
                        Stage::Decay => {
                            v.level = sustain[ctx] + (v.level - sustain[ctx]) * decay_coefficient[ctx];
                        }
                        Stage::Release => {
                            v.level *= release_coefficient[ctx];
                            if v.level < 1e-4 {
                                finished_release = true;
                            }
                        }
                    }
                }
                if finished_release {
                    if let Some(note) = self.finish_voice(vi) {
                        if pending_n < VOICES {
                            pending[pending_n] = (absolute, note);
                            pending_n += 1;
                        }
                    }
                    continue;
                }
                let v = &mut self.voices[vi];
                let patch = &settings[ctx];
                let target_bend = channel_bend[v.channel as usize];
                v.bend = follow(v.bend, target_bend, control_glide);
                let target_wheel = channel_mod_wheel[v.channel as usize];
                v.mod_wheel = follow(v.mod_wheel, target_wheel, control_glide);
                let depth = (if patch[5] > 0.0 { patch[6] } else { 0.0 })
                    + (if patch[9] == 0.0 { v.mod_wheel * if patch[6] > 0.0 { patch[6] } else { WHEEL_DEPTH } } else { 0.0 });
                let octaves = v.bend * patch[8] / 12.0 + (if depth > 0.0 { (2.0 * PI * v.lfo_phase).sin() * depth / 1200.0 } else { 0.0 });
                let mut increment = v.increment;
                if octaves != 0.0 {
                    increment *= 2.0_f64.powf(octaves);
                }
                v.lfo_phase += (if patch[5] > 0.0 { patch[5] } else { WHEEL_RATE }) / rate;
                v.lfo_phase -= v.lfo_phase.floor();
                let mode = patch[3] as i32;
                let dt = 0.49_f64.min(if mode == 1 { increment / detune[ctx] } else { increment });
                let oscillator = if mode == 2 {
                    let shifted = if v.phase < 0.5 { v.phase + 0.5 } else { v.phase - 0.5 };
                    (if v.phase < 0.5 { 1.0 } else { -1.0 }) + poly_blep(v.phase, dt) - poly_blep(shifted, dt)
                } else {
                    let mut o = 2.0 * v.phase - 1.0 - poly_blep(v.phase, dt);
                    if mode == 1 {
                        let dt2 = 0.49_f64.min(increment * detune[ctx]);
                        o = 0.5 * (o + 2.0 * v.phase2 - 1.0 - poly_blep(v.phase2, dt2));
                        v.phase2 += dt2;
                        if v.phase2 >= 1.0 {
                            v.phase2 -= 1.0;
                        }
                    }
                    o
                };
                v.phase += dt;
                if v.phase >= 1.0 {
                    v.phase -= 1.0;
                }
                let brightness = patch[0];
                let pressure = patch[2];
                levels[ctx] = patch[1];
                let cutoff = (120.0
                    + v.level * v.level * 5000.0 * v.velocity * brightness
                    + v.pressure * pressure * PRESSURE_CUTOFF)
                    .clamp(20.0, rate * 0.49);
                let g = 1.0 - (-2.0 * PI * cutoff / rate).exp();
                v.low1 += g * (oscillator - v.low1);
                v.low2 += g * (v.low1 - v.low2);
                let bus = v.output_bus as usize;
                let bus = if bus < 9 { bus_to[bus] } else { 0 };
                mix[ctx][bus] += v.low2 * v.level * v.velocity * 0.35 * Self::amplitude(v, si as u32);
            }
            for bus in 0..9 {
                if bus >= block.output_ports() {
                    break;
                }
                let mut sum = 0.0;
                let mut any = false;
                for c in 0..CONTEXTS {
                    if mix[c][bus] != 0.0 {
                        let y = (mix[c][bus] * levels[c]).tanh();
                        // A retiring sound's main output goes to the host's ring-out pair when it gave one.
                        let rung = bus == 0
                            && retiring[c]
                            && block
                                .ring_out(ring_fading[c])
                                .map(|[left, right]| {
                                    left[si] += y as f32;
                                    right[si] += y as f32;
                                })
                                .is_some();
                        if !rung {
                            any = true;
                            sum += y;
                        }
                    }
                }
                if any {
                    if let Some([left, right]) = block.outputs::<2>(bus) {
                        left[si] = sum as f32;
                        right[si] = sum as f32;
                    }
                }
            }
        }
        let to_abs = offset + frames as u32;
        let at_end = to_abs.saturating_sub(1);
        for i in 0..VOICES {
            if self.voices[i].active && self.voices[i].choke_length != 0 {
                let left = self.voices[i].choke_left;
                let new_left = if left > frames as u32 { left - frames as u32 } else { 0 };
                self.voices[i].choke_left = new_left;
                if new_left == 0 {
                    if let Some(note) = self.finish_voice(i) {
                        if pending_n < VOICES {
                            pending[pending_n] = (at_end, note);
                            pending_n += 1;
                        }
                    }
                }
            }
        }
        self.event_time = to_abs;
        for &(time, note) in &pending[..pending_n] {
            let at = time.saturating_sub(offset);
            let _ = block.note_end(note, at);
        }
    }

    // A loaded snapshot counts every voice as ended (Playing::restore); end ours without unpinning.
    fn restored(&mut self, params: &Params) {
        for v in &mut self.voices {
            v.active = false;
        }
        self.slot_voices = [0; CONTEXTS];
        self.fading = [false; CONTEXTS];
        self.sustain_down = [false; 16];
        self.channel_bend = [0.0; 16];
        self.channel_mod_wheel = [0.0; 16];
        let values = self.playing.patch(self.playing.slot(0)).map_or(DEFAULTS, |p| p.values);
        for (i, &value) in values.iter().enumerate() {
            let _ = params.set(i as u32 + 1, value);
        }
    }
}

impl Plugin for BasicSynth {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.basic-synth",
        name: c"Oscairn Basic Synth",
        vendor: c"Oscairn",
        version: c"0.3.4",
        description: c"A small polyphonic subtractive synth for tests and demos",
        url: c"https://github.com/oscairn/oscairn",
        features: &[c"instrument", c"synthesizer", c"stereo"],
    };
    const PARAMS: &'static [Param] = PARAMS;
    const AUDIO_INPUTS: &'static [AudioPort] = &[];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[
        AudioPort::STEREO,
        BUS_1,
        BUS_2,
        BUS_3,
        BUS_4,
        BUS_5,
        BUS_6,
        BUS_7,
        BUS_8,
    ];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const NOTE_OUTPUTS: &'static [NotePort] = &[];
    const STATE_VERSION: u32 = 2;
    const CLAMP_BEFORE_ROUND: bool = true;
    const VOICE_BUDGET: bool = true;
    const VOICE_IMPORTANCE: bool = true;
    const HONORS_VOLUME: bool = true;
    const PORT_ACTIVATION: bool = true;
    const SOUND_CONTEXTS: bool = true;
    const PRESET_CONTEXTS: bool = true;
    const SOUND_SNAPSHOTS: bool = true;
    const RING_OUT: bool = true;
    const SAVES_SOUNDS: bool = true;
    const DYNAMIC_PARAM_INFO: bool = false;

    fn new(_host: Host) -> Self {
        let (contexts, playing) = Contexts::new(CONTEXTS, DEFAULT_PATCH);
        BasicSynth {
            sample_rate: 48000.0,
            voices: [FREE_VOICE; VOICES],
            notes_started: 0,
            sounds: Arc::new(SynthSounds(contexts)),
            playing,
            slot_voices: [0; CONTEXTS],
            sustain_down: [false; 16],
            channel_bend: [0.0; 16],
            channel_mod_wheel: [0.0; 16],
            fading: [false; CONTEXTS],
            choke_frames: 144,
            voice_limits: EMPTY_LIMITS,
            importance_report: RefCell::new(Importance::new()),
            voice_rate: 48000.0,
            event_time: 0,
            steady_known: false,
            steady_base: -1,
            control_glide: 1.0 - (-1.0 / 240.0_f64).exp(),
        }
    }

    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.sample_rate = rate;
        self.set_sample_rate(rate);
        self.reset_voices();
    }

    fn reset(&mut self) {
        self.reset_voices();
    }

    fn sound_contexts(&self) -> Option<Arc<dyn SoundContexts>> {
        Some(self.sounds.clone())
    }

    // At a block's start (and a flush): the queued selections, then, with audio to render, the voice limits.
    fn begin_block(&mut self, block: &mut Block) {
        self.apply_selections(block);
        if block.output_ports() == 0 {
            return;
        }
        let steady = block.steady_time();
        self.steady_known = steady >= 0;
        self.steady_base = if steady >= 0 { steady - i64::from(block.offset()) } else { -1 };
        self.event_time = block.offset();
        self.keep_within_limits();
    }

    fn event(&mut self, event: &Event, block: &mut Block) {
        BasicSynth::event(self, event, block);
    }

    fn render(&mut self, block: &mut Block) {
        BasicSynth::render(self, block);
    }

    /// Asleep with no voice sounding (a fading one is still active) and no selection waiting for a block's start.
    fn status(&self, _input_silent: bool) -> Status {
        if self.voices.iter().any(|v| v.active) || self.playing.changes_queued() {
            Status::Continue
        } else {
            Status::Sleep
        }
    }

    // The state is the C++ plugin's own bytes, with no crate container: every sound, and what each channel plays.
    fn save_state(&self, _params: &Params, out: &mut Vec<u8>) -> bool {
        let mut sounds = Saved::default();
        let selection = self.playing.save(|slot, name, patch| sounds[slot] = Some((name.to_owned(), *patch)));
        write_snapshot(&sounds, &selection, out);
        true
    }

    fn load_foreign(&mut self, body: &[u8], params: &Params) -> Result<(), String> {
        self.playing.restore(parse_snapshot(body)?)?;
        self.restored(params);
        Ok(())
    }

    // One sound as a whole snapshot of its own: its Default, on every channel and the main output.
    fn save_sound(&self, id: u32, out: &mut Vec<u8>) -> bool {
        let Some(at) = self.playing.find(id) else { return false };
        let mut sounds = Saved::default();
        self.playing.save(|slot, name, patch| {
            if slot == at {
                let mut patch = *patch;
                patch.values[7] = 0.0; // its Output bus: Main
                sounds[0] = Some((name.to_owned(), patch));
            }
        });
        write_snapshot(&sounds, &[0; 16], out);
        true
    }

    fn value_to_text(id: u32, value: f64) -> Result<String, ()> {
        if !(1..=14).contains(&id) || !value.is_finite() {
            return Err(());
        }
        let index = (id - 1) as usize;
        let value = value.clamp(0.0, MAX[index]);
        Ok(match id {
            4 => OSCILLATORS[value.round() as usize].to_owned(),
            10 => WHEEL_TARGETS[value.round() as usize].to_owned(),
            8 => {
                // basic_synth.cpp paramsToText: round(clamp(value, 0, 8)); 0 is Main, 1..8 are Bus N.
                let bus = value.round() as i32;
                if bus == 0 { "Main".to_owned() } else { format!("Bus {bus}") }
            }
            1 | 2 | 3 | 13 => format!("{:.0}%", value * 100.0),
            11 | 12 | 14 => format!("{:.3} s", value),
            _ => format!("{:.1} {}", value, UNITS[index]),
        })
    }

    fn text_to_value(id: u32, text: &str) -> Result<f64, ()> {
        let param = Self::PARAMS.iter().find(|p| p.id == id).ok_or(())?;
        let text = std::ffi::CString::new(text).map_err(|_| ())?;
        parse_text(param, &text).ok_or(())
    }
    fn set_voice_limits(&mut self, limit: u32, contexts: &[VoiceContext]) {
        self.voice_limits.set(limit, contexts);
    }

    fn active_voices(&self) -> (u32, f64) {
        let mut n = 0;
        for v in &self.voices {
            if v.active {
                n += 1;
            }
        }
        (n, 0.0)
    }

    fn voice_notes(&self, out: &mut [VoiceNote]) -> usize {
        let mut notes = [VoiceNote::default(); VOICES];
        let mut count = 0usize;
        for v in &self.voices {
            if !v.active {
                continue;
            }
            let loudness = self.loudness(v) as f32;
            let mut found = false;
            for n in &mut notes[..count] {
                if n.note_id == v.note_id && n.port_index == 0 && n.channel == v.channel && n.key == v.key {
                    n.voices += 1;
                    n.loudness = n.loudness.max(loudness);
                    found = true;
                    break;
                }
            }
            if !found && count < VOICES {
                notes[count] = VoiceNote {
                    note_id: v.note_id,
                    port_index: 0,
                    channel: v.channel,
                    key: v.key,
                    voices: 1,
                    loudness,
                };
                count += 1;
            }
        }
        let n = if out.is_empty() { 0 } else { count.min(out.len()) };
        out[..n].copy_from_slice(&notes[..n]);
        n
    }

    fn voice_importance(&self, out: &mut [VoiceImportance]) -> usize {
        let candidates = self.candidates();
        let limits = self.voice_limits;
        self.importance_report.borrow_mut().list(&candidates, &limits);
        self.importance_report.borrow_mut().write(out)
    }
}

oscairn_plugin::entry!(BasicSynth; presets = Factory);

fn parse_text(param: &Param, text: &CStr) -> Option<f64> {
    let id = param.id;
    if !(1..=14).contains(&id) {
        return None;
    }
    let bytes = text.to_bytes();
    if id == 4 {
        for (i, label) in OSCILLATORS.iter().enumerate() {
            if bytes == label.as_bytes() {
                return Some(i as f64);
            }
        }
    }
    if id == 10 {
        for (i, label) in WHEEL_TARGETS.iter().enumerate() {
            if bytes == label.as_bytes() {
                return Some(i as f64);
            }
        }
    }
    if id == 8 {
        if bytes == b"Main" {
            return Some(0.0);
        }
        // basic_synth.cpp paramsFromText: sscanf(text, "Bus %u%n", &bus, &used) with nothing
        // after the name and a bus in 1..=8; the format's space matches any run of whitespace
        // (including none) and %u takes leading whitespace and a sign.
        if let Some(mut rest) = bytes.strip_prefix(b"Bus") {
            while rest.first().is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)) {
                rest = &rest[1..];
            }
            let neg = match rest.first() {
                Some(b'+') => { rest = &rest[1..]; false }
                Some(b'-') => { rest = &rest[1..]; true }
                _ => false,
            };
            if !rest.is_empty() && rest.iter().all(|b| b.is_ascii_digit()) {
                let mut v: u32 = 0;
                for &d in rest {
                    v = v.wrapping_mul(10).wrapping_add(u32::from(d - b'0'));
                }
                let bus = if neg { v.wrapping_neg() } else { v };
                if (1..=8).contains(&bus) {
                    return Some(f64::from(bus));
                }
            }
        }
    }
    // basic_synth.cpp paramsFromText: strtod, then optional spaces before the exact unit (or the end).
    let mut end = std::ptr::null_mut();
    // SAFETY: text is a live NUL-terminated C string and end is a valid out pointer.
    let parsed = unsafe { strtod(text.as_ptr(), &mut end) };
    if end as *const c_char == text.as_ptr() || !parsed.is_finite() {
        return None;
    }
    let consumed = (end as usize).saturating_sub(text.as_ptr() as usize);
    let mut rest = &bytes[consumed..];
    while rest.first() == Some(&b' ') {
        rest = &rest[1..];
    }
    if !rest.is_empty() && rest != param.unit.as_bytes() {
        return None;
    }
    let parsed = if id <= 3 || id == 13 { parsed / 100.0 } else { parsed };
    if parsed < 0.0 || parsed > param.max || (param.is_stepped() && parsed != parsed.round()) {
        return None;
    }
    Some(parsed)
}
