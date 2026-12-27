// SPDX-License-Identifier: AGPL-3.0-or-later
//! The patch: the module types and their knobs, the patch tree read into plain data, and the factory presets
//! (ported from upstream/modular/mt_modular_modules.cpp and mt_modular_patch.cpp, JUCE removed).
use crate::tree::{Tree, Var};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    Linear,
    /// The minimum is above 0.
    Log,
    /// Whole numbers from the minimum to the maximum.
    Steps,
}

#[derive(Clone, Copy, Debug)]
pub struct ParamSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub unit: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub curve: Curve,
    pub choices: &'static [&'static str],
}

/// `juce::jlimit`, NaN passing through as the C++ does.
#[inline]
pub fn jlimit(lo: f32, hi: f32, v: f32) -> f32 {
    if v < lo {
        lo
    } else if hi < v {
        hi
    } else {
        v
    }
}

impl ParamSpec {
    /// Modulation adds in this normal space (0 to 1 of the knob's travel).
    pub fn to_normal(&self, value: f32) -> f32 {
        let value = jlimit(self.min, self.max, value);
        if self.max <= self.min {
            return 0.0;
        }
        if self.curve == Curve::Log {
            return (value / self.min).ln() / (self.max / self.min).ln();
        }
        (value - self.min) / (self.max - self.min)
    }
    pub fn from_normal(&self, normal: f32) -> f32 {
        let normal = jlimit(0.0, 1.0, normal);
        match self.curve {
            Curve::Log => self.min * (self.max / self.min).powf(normal),
            Curve::Steps => (self.min + normal * (self.max - self.min)).round(),
            Curve::Linear => self.min + normal * (self.max - self.min),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Source,
    Processor,
    Modulator,
    Effect,
}

/// What a module's DSP is (one per module type).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Osc,
    Noise,
    Filter,
    Formant,
    Ring,
    Vca,
    Adsr,
    Lfo,
    Random,
    Math,
    Drive,
    Delay,
    Crush,
    Pan,
    FxDelay,
    Chorus,
    Reverb,
    FxDrive,
}

#[derive(Debug)]
pub struct ModuleSpec {
    pub type_: &'static str,
    pub name: &'static str,
    pub role: Role,
    pub kind: Kind,
    pub params: &'static [ParamSpec],
}

impl ModuleSpec {
    pub fn find_param(&self, id: &str) -> Option<usize> {
        self.params.iter().position(|p| p.id == id)
    }
}

const fn p(id: &'static str, name: &'static str, unit: &'static str, min: f32, max: f32, default: f32) -> ParamSpec {
    ParamSpec { id, name, unit, min, max, default, curve: Curve::Linear, choices: &[] }
}
const fn log(id: &'static str, name: &'static str, unit: &'static str, min: f32, max: f32, default: f32) -> ParamSpec {
    ParamSpec { curve: Curve::Log, ..p(id, name, unit, min, max, default) }
}
const fn steps(id: &'static str, name: &'static str, min: f32, max: f32, default: f32, choices: &'static [&'static str]) -> ParamSpec {
    ParamSpec { curve: Curve::Steps, choices, ..p(id, name, "", min, max, default) }
}

pub const SYNC_CHOICES: &[&str] = &["Free", "4 Bars", "2 Bars", "1 Bar", "1/2", "1/4", "1/8", "1/16", "1/32", "1/4 T", "1/8 T", "1/16 T", "1/4 D", "1/8 D"];
const BEATS: [f64; 14] = [0.0, 16.0, 8.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 2.0 / 3.0, 1.0 / 3.0, 1.0 / 6.0, 1.5, 0.75];
/// A sync choice's length in beats; 0 for Free (the knob's own rate or time).
pub fn sync_beats(choice: i32) -> f64 {
    usize::try_from(choice).ok().and_then(|c| BEATS.get(c)).copied().unwrap_or(0.0)
}

const OFF_ON: &[&str] = &["Off", "On"];
const POLARITY: &[&str] = &["Bipolar", "Unipolar"];

/// Every module type, in the order a module picker lists them; then the effects.
pub static SPECS: [ModuleSpec; 18] = [
    ModuleSpec {
        type_: "osc",
        name: "Oscillator",
        role: Role::Source,
        kind: Kind::Osc,
        params: &[
            steps("wave", "Wave", 0.0, 3.0, 2.0, &["Sine", "Triangle", "Saw", "Square"]),
            p("tune", "Tune", "st", -48.0, 48.0, 0.0),
            p("fine", "Fine", "ct", -100.0, 100.0, 0.0),
            p("pw", "Pulse Width", "", 0.05, 0.95, 0.5),
            p("level", "Level", "", 0.0, 1.0, 0.5),
            steps("input", "Input", 0.0, 2.0, 0.0, &["Add", "Phase Mod", "Replace"]),
            p("pm", "PM Depth", "", 0.0, 4.0, 1.0),
            steps("unison", "Unison", 1.0, 7.0, 1.0, &[]),
            p("spread", "Spread", "ct", 0.0, 100.0, 20.0),
        ],
    },
    ModuleSpec {
        type_: "noise",
        name: "Noise",
        role: Role::Source,
        kind: Kind::Noise,
        params: &[p("color", "Color", "", 0.0, 1.0, 0.0), p("level", "Level", "", 0.0, 1.0, 0.5)],
    },
    ModuleSpec {
        type_: "filter",
        name: "Filter",
        role: Role::Processor,
        kind: Kind::Filter,
        params: &[
            steps("mode", "Mode", 0.0, 4.0, 0.0, &["Low Pass", "Band Pass", "High Pass", "Notch", "Ladder LP"]),
            log("cutoff", "Cutoff", "Hz", 20.0, 20000.0, 2000.0),
            p("reso", "Resonance", "", 0.0, 1.0, 0.2),
            p("track", "Key Track", "", 0.0, 1.0, 0.0),
        ],
    },
    ModuleSpec {
        type_: "formant",
        name: "Formant",
        role: Role::Processor,
        kind: Kind::Formant,
        params: &[
            p("vowel", "Vowel", "", 0.0, 4.0, 0.0),
            p("shift", "Shift", "st", -12.0, 12.0, 0.0),
            p("reso", "Resonance", "", 0.0, 1.0, 0.5),
            p("mix", "Mix", "", 0.0, 1.0, 1.0),
        ],
    },
    ModuleSpec {
        type_: "ring",
        name: "Ring Mod",
        role: Role::Processor,
        kind: Kind::Ring,
        params: &[
            steps("track", "Key Track", 0.0, 1.0, 1.0, OFF_ON),
            p("tune", "Tune", "st", -24.0, 48.0, 7.0),
            log("freq", "Freq", "Hz", 20.0, 5000.0, 440.0),
            p("mix", "Mix", "", 0.0, 1.0, 1.0),
        ],
    },
    ModuleSpec { type_: "vca", name: "VCA", role: Role::Processor, kind: Kind::Vca, params: &[p("gain", "Gain", "", 0.0, 1.0, 1.0)] },
    ModuleSpec {
        type_: "adsr",
        name: "Envelope",
        role: Role::Modulator,
        kind: Kind::Adsr,
        params: &[
            log("attack", "Attack", "s", 0.001, 10.0, 0.005),
            log("decay", "Decay", "s", 0.001, 10.0, 0.3),
            p("sustain", "Sustain", "", 0.0, 1.0, 0.7),
            log("release", "Release", "s", 0.001, 10.0, 0.3),
            p("velocity", "Velocity", "", 0.0, 1.0, 0.5),
        ],
    },
    ModuleSpec {
        type_: "lfo",
        name: "LFO",
        role: Role::Modulator,
        kind: Kind::Lfo,
        params: &[
            steps("shape", "Shape", 0.0, 4.0, 0.0, &["Sine", "Triangle", "Saw", "Square", "Random"]),
            log("rate", "Rate", "Hz", 0.02, 40.0, 2.0),
            steps("retrig", "Retrigger", 0.0, 1.0, 1.0, OFF_ON),
            steps("polarity", "Polarity", 0.0, 1.0, 0.0, POLARITY),
            p("amount", "Amount", "", 0.0, 1.0, 1.0),
            steps("sync", "Sync", 0.0, 13.0, 0.0, SYNC_CHOICES),
        ],
    },
    ModuleSpec {
        type_: "random",
        name: "Random",
        role: Role::Modulator,
        kind: Kind::Random,
        params: &[steps("polarity", "Polarity", 0.0, 1.0, 0.0, POLARITY)],
    },
    ModuleSpec {
        type_: "math",
        name: "Math",
        role: Role::Processor,
        kind: Kind::Math,
        params: &[
            p("gain", "Gain", "", -4.0, 4.0, 1.0),
            p("offset", "Offset", "", -1.0, 1.0, 0.0),
            steps("shape", "Shape", 0.0, 2.0, 0.0, &["Linear", "Rectify", "Clip"]),
        ],
    },
    ModuleSpec {
        type_: "drive",
        name: "Drive",
        role: Role::Processor,
        kind: Kind::Drive,
        params: &[
            p("drive", "Drive", "", 0.0, 1.0, 0.3),
            p("fold", "Fold", "", 0.0, 1.0, 0.0),
            p("bias", "Bias", "", -1.0, 1.0, 0.0),
            p("level", "Level", "", 0.0, 1.0, 0.7),
        ],
    },
    ModuleSpec {
        type_: "delay",
        name: "Delay",
        role: Role::Processor,
        kind: Kind::Delay,
        params: &[
            log("time", "Time", "ms", 0.1, 1000.0, 250.0),
            steps("track", "Key Track", 0.0, 1.0, 0.0, OFF_ON),
            p("tune", "Tune", "st", -24.0, 24.0, 0.0),
            p("feedback", "Feedback", "", -0.99, 0.99, 0.5),
            p("damp", "Damping", "", 0.0, 1.0, 0.2),
            p("mix", "Mix", "", 0.0, 1.0, 0.5),
        ],
    },
    ModuleSpec {
        type_: "crush",
        name: "Crusher",
        role: Role::Processor,
        kind: Kind::Crush,
        params: &[steps("bits", "Bits", 1.0, 16.0, 8.0, &[]), steps("rate", "Downsample", 1.0, 32.0, 1.0, &[]), p("mix", "Mix", "", 0.0, 1.0, 1.0)],
    },
    ModuleSpec { type_: "pan", name: "Pan", role: Role::Processor, kind: Kind::Pan, params: &[p("pan", "Pan", "", -1.0, 1.0, 0.0)] },
    ModuleSpec {
        type_: "fxdelay",
        name: "Stereo Delay",
        role: Role::Effect,
        kind: Kind::FxDelay,
        params: &[
            log("time", "Time", "ms", 10.0, 2000.0, 375.0),
            p("feedback", "Feedback", "", 0.0, 0.95, 0.4),
            steps("pingpong", "Ping-Pong", 0.0, 1.0, 1.0, OFF_ON),
            p("damp", "Damping", "", 0.0, 1.0, 0.3),
            p("mix", "Mix", "", 0.0, 1.0, 0.3),
            steps("sync", "Sync", 0.0, 13.0, 0.0, SYNC_CHOICES),
        ],
    },
    ModuleSpec {
        type_: "chorus",
        name: "Chorus",
        role: Role::Effect,
        kind: Kind::Chorus,
        params: &[log("rate", "Rate", "Hz", 0.05, 5.0, 0.4), p("depth", "Depth", "", 0.0, 1.0, 0.5), p("mix", "Mix", "", 0.0, 1.0, 0.5)],
    },
    ModuleSpec {
        type_: "reverb",
        name: "Reverb",
        role: Role::Effect,
        kind: Kind::Reverb,
        params: &[
            p("size", "Size", "", 0.0, 1.0, 0.6),
            p("damp", "Damping", "", 0.0, 1.0, 0.4),
            p("width", "Width", "", 0.0, 1.0, 1.0),
            p("mix", "Mix", "", 0.0, 1.0, 0.25),
        ],
    },
    ModuleSpec {
        type_: "fxdrive",
        name: "Saturator",
        role: Role::Effect,
        kind: Kind::FxDrive,
        params: &[p("drive", "Drive", "", 0.0, 1.0, 0.3), log("tone", "Tone", "Hz", 200.0, 20000.0, 8000.0), p("level", "Level", "", 0.0, 1.0, 0.8)],
    },
];

pub fn find_spec(type_: &str) -> Option<&'static ModuleSpec> {
    SPECS.iter().find(|s| s.type_ == type_)
}

/// Modulation sources other than modulator modules, by source index.
pub const VELOCITY: usize = 0;
pub const NOTE: usize = 1;
pub const GATE: usize = 2;
pub const MOD_WHEEL: usize = 3;
pub const BEND: usize = 4;
pub const PRESSURE: usize = 5;
pub const MACRO1: usize = 6;
pub const NUM_BUILTIN: usize = MACRO1 + 8;

pub fn find_builtin_source(id: &str) -> Option<usize> {
    const NAMES: [&str; NUM_BUILTIN] =
        ["velocity", "note", "gate", "modwheel", "bend", "pressure", "macro1", "macro2", "macro3", "macro4", "macro5", "macro6", "macro7", "macro8"];
    NAMES.iter().position(|n| *n == id)
}
/// The same for every voice, so it may modulate effects.
pub fn is_global_source(s: usize) -> bool {
    s == MOD_WHEEL || s == BEND || (MACRO1..NUM_BUILTIN).contains(&s)
}

pub const MAX_VOICES: i32 = 16;
pub const DEFAULT_VOICES: i32 = 8;
pub const MAX_GLIDE: f32 = 2.0;
pub const POLY: i32 = 0;
pub const MONO: i32 = 1;
pub const LEGATO: i32 = 2;
pub const ARP_OFF: i32 = 0;
pub const ARP_UP: i32 = 1;
pub const ARP_DOWN: i32 = 2;
pub const ARP_UP_DOWN: i32 = 3;
pub const ARP_RANDOM: i32 = 4;
pub const ARP_AS_PLAYED: i32 = 5;
const ARP_RATE_BEATS: [f64; 6] = [1.0, 0.5, 0.25, 0.125, 1.0 / 3.0, 1.0 / 6.0];
pub fn arp_rate_beats(rate: i32) -> f64 {
    ARP_RATE_BEATS[rate.clamp(0, ARP_RATE_BEATS.len() as i32 - 1) as usize]
}

#[derive(Clone, Debug)]
pub struct Mod {
    pub param: String,
    pub source: String,
    pub depth: f32,
}

#[derive(Clone, Debug)]
pub struct Cable {
    pub source: String,
    pub amount: f32,
}

#[derive(Clone, Debug)]
pub struct Module {
    pub id: i32,
    pub spec: &'static ModuleSpec,
    /// The column, or an effect's slot.
    pub col: i32,
    pub row: i32,
    /// One per spec parameter, in its units.
    pub values: Vec<f32>,
    pub mods: Vec<Mod>,
    pub cables: Vec<Cable>,
}

/// A patch read out of its tree: plain data the engine builds from.
#[derive(Clone, Debug)]
pub struct Desc {
    pub voices: i32,
    pub play_mode: i32,
    pub glide: f32,
    pub arp: i32,
    pub arp_rate: i32,
    pub arp_octaves: i32,
    pub arp_gate: f32,
    /// Column, then row order; unknown types are skipped.
    pub modules: Vec<Module>,
    /// Slot order.
    pub effects: Vec<Module>,
}

/// A number read from a hostile state: NaN or infinity (which JUCE passes on into the sound) takes the default.
fn finite(v: f32, default: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        default
    }
}

fn clamp_int(lo: i32, hi: i32, v: i32) -> i32 {
    if v < lo {
        lo
    } else if hi < v {
        hi
    } else {
        v
    }
}

/// The most a loaded state may hold; more is refused, as a host's state is not trusted.
pub const MAX_MODULES: usize = 64;
pub const MAX_EFFECTS: usize = 16;
pub const MAX_MODS: usize = 256;
pub const MAX_CABLES: usize = 256;

/// Whether a patch tree is within the limits above.
pub fn within_limits(patch: &Tree) -> bool {
    let count = |kind: &str| patch.children.iter().filter(|m| m.kind == kind).count();
    let inner = |kind: &str| patch.children.iter().flat_map(|m| &m.children).filter(|r| r.kind == kind).count();
    count("MODULE") <= MAX_MODULES && count("FX") <= MAX_EFFECTS && inner("MOD") <= MAX_MODS && inner("CABLE") <= MAX_CABLES
}

impl Desc {
    pub fn from_tree(patch: &Tree) -> Desc {
        let mut d = Desc {
            voices: clamp_int(1, MAX_VOICES, patch.int("voices", DEFAULT_VOICES)),
            play_mode: clamp_int(POLY, LEGATO, patch.int("playMode", POLY)),
            glide: jlimit(0.0, MAX_GLIDE, finite(patch.float("glide", 0.0), 0.0)),
            arp: clamp_int(ARP_OFF, ARP_AS_PLAYED, patch.int("arp", ARP_OFF)),
            arp_rate: clamp_int(0, ARP_RATE_BEATS.len() as i32 - 1, patch.int("arpRate", 2)),
            arp_octaves: clamp_int(1, 4, patch.int("arpOctaves", 1)),
            arp_gate: jlimit(0.05, 1.0, finite(patch.float("arpGate", 0.5), 0.5)),
            modules: Vec::new(),
            effects: Vec::new(),
        };
        for m in &patch.children {
            let is_effect = m.kind == "FX";
            if !is_effect && m.kind != "MODULE" {
                continue;
            }
            let Some(spec) = find_spec(&m.text("type")) else { continue };
            if is_effect != (spec.role == Role::Effect) {
                continue; // from a newer build, or a typo: skipped rather than failing the patch
            }
            let mut module = Module {
                id: m.int("id", 0),
                spec,
                col: m.int(if is_effect { "slot" } else { "col" }, 0),
                row: if is_effect { 0 } else { m.int("row", 0) },
                values: spec.params.iter().map(|p| jlimit(p.min, p.max, finite(m.float(p.id, p.default), p.default))).collect(),
                mods: Vec::new(),
                cables: Vec::new(),
            };
            for r in &m.children {
                if r.kind == "MOD" {
                    module.mods.push(Mod { param: r.text("param"), source: r.text("source"), depth: jlimit(-1.0, 1.0, finite(r.float("depth", 0.0), 0.0)) });
                } else if r.kind == "CABLE" && !is_effect {
                    module.cables.push(Cable { source: r.text("source"), amount: jlimit(-1.0, 1.0, finite(r.float("amount", 1.0), 1.0)) });
                }
            }
            if is_effect {
                d.effects.push(module);
            } else {
                d.modules.push(module);
            }
        }
        for list in [&mut d.modules, &mut d.effects] {
            list.sort_by_key(|m| (m.col, m.row, m.id)); // stable, as std::stable_sort
        }
        d
    }

    /// Everything but knob values and depths: two patches with the same key differ only in values, which the engine
    /// changes without rebuilding.
    pub fn structure_key(&self) -> String {
        use std::fmt::Write;
        let mut k = format!("v{}", self.voices);
        for m in &self.modules {
            let _ = write!(k, "|{}:{}@{},{}", m.id, m.spec.type_, m.col, m.row);
            for r in &m.mods {
                let _ = write!(k, ";{}<{}", r.param, r.source);
            }
            for c in &m.cables {
                let _ = write!(k, ";in<{}", c.source);
            }
        }
        for e in &self.effects {
            let _ = write!(k, "|fx{}:{}@{}", e.id, e.spec.type_, e.col);
            for r in &e.mods {
                let _ = write!(k, ";{}<{}", r.param, r.source);
            }
        }
        k
    }

    pub fn index_of(&self, id: i32) -> Option<usize> {
        self.modules.iter().position(|m| m.id == id)
    }
}

/// A module's id from "module:<id>", as `fromFirstOccurrenceOf(":").getIntValue()` reads it.
pub fn module_source(source: &str) -> Option<i32> {
    source.strip_prefix("module:").map(crate::tree::int_value)
}

/// Builds patch trees in code, as the C++ `PatchBuilder`: values are stored as doubles of the floats given.
struct Builder {
    tree: Tree,
    next_id: i32,
}

fn module(id: i32) -> String {
    format!("module:{id}")
}

impl Builder {
    fn new(name: &str, voices: i32) -> Builder {
        let mut tree = Tree::new("MODULAR_PATCH");
        tree.set("name", Var::Str(name.into())).set("voices", Var::Int(voices));
        Builder { tree, next_id: 1 }
    }
    fn node(&mut self, kind: &str, type_: &str, place: &[(&str, i32)], values: &[(&str, f32)]) -> i32 {
        let id = self.next_id;
        self.next_id += 1;
        let mut m = Tree::new(kind);
        m.set("id", Var::Int(id)).set("type", Var::Str(type_.into()));
        for (k, v) in place {
            m.set(k, Var::Int(*v));
        }
        for (k, v) in values {
            debug_assert!(find_spec(type_).and_then(|s| s.find_param(k)).is_some(), "{type_}.{k}");
            m.set(k, Var::Double(f64::from(*v)));
        }
        self.tree.children.push(m);
        id
    }
    fn add(&mut self, type_: &str, col: i32, row: i32, values: &[(&str, f32)]) -> i32 {
        self.node("MODULE", type_, &[("col", col), ("row", row)], values)
    }
    fn effect(&mut self, type_: &str, slot: i32, values: &[(&str, f32)]) -> i32 {
        self.node("FX", type_, &[("slot", slot)], values)
    }
    fn target(&mut self, id: i32) -> &mut Tree {
        // `getChildWithProperty(id, Target)`: the first child with that id.
        let i = self.tree.children.iter().position(|c| c.get("id") == Some(&Var::Int(id))).expect("a module of this patch");
        &mut self.tree.children[i]
    }
    fn modulate(&mut self, target: i32, param: &str, source: &str, depth: f32) -> &mut Builder {
        let mut r = Tree::new("MOD");
        r.set("param", Var::Str(param.into())).set("source", Var::Str(source.into())).set("depth", Var::Double(f64::from(depth)));
        self.target(target).children.push(r);
        self
    }
    fn cable(&mut self, target: i32, source: i32, amount: f32) {
        let mut c = Tree::new("CABLE");
        c.set("source", Var::Str(module(source))).set("amount", Var::Double(f64::from(amount)));
        self.target(target).children.push(c);
    }
    fn macro_name(&mut self, m: usize, name: &str) -> &mut Builder {
        self.tree.set(&format!("macroName{}", m + 1), Var::Str(name.into()));
        self
    }
    fn set(&mut self, name: &str, v: Var) -> &mut Builder {
        self.tree.set(name, v);
        self
    }
}

const SYNC_1_BAR: f32 = 3.0;
const SYNC_2_BARS: f32 = 2.0;
const SYNC_8TH_DOTTED: f32 = 13.0;

fn init() -> Tree {
    let mut b = Builder::new("Init", DEFAULT_VOICES);
    let flt = b.add("filter", 0, 1, &[("cutoff", 1200.0), ("reso", 0.15)]);
    let vca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let env = b.add("adsr", 1, 0, &[]);
    b.add("osc", 0, 0, &[("wave", 2.0), ("level", 0.5)]);
    b.modulate(vca, "gain", &module(env), 1.0);
    b.modulate(flt, "cutoff", "macro1", 0.4).modulate(flt, "reso", "macro2", 0.8);
    b.tree
}

fn basic_poly() -> Tree {
    let mut b = Builder::new("Basic Poly", DEFAULT_VOICES);
    b.add("osc", 0, 0, &[("wave", 2.0), ("fine", -4.0), ("level", 0.35)]);
    b.add("osc", 0, 1, &[("wave", 2.0), ("fine", 4.0), ("level", 0.35)]);
    b.add("osc", 0, 2, &[("wave", 3.0), ("tune", -12.0), ("level", 0.3)]);
    let flt = b.add("filter", 0, 3, &[("cutoff", 1800.0), ("reso", 0.25)]);
    let vca = b.add("vca", 0, 4, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.005), ("decay", 0.4), ("sustain", 0.6), ("release", 0.3), ("velocity", 1.0)]);
    let fenv = b.add("adsr", 1, 1, &[("attack", 0.001), ("decay", 0.35), ("sustain", 0.0), ("release", 0.35), ("velocity", 0.0)]);
    b.modulate(vca, "gain", &module(amp), 1.0);
    b.modulate(flt, "cutoff", &module(fenv), 0.27);
    b.modulate(flt, "cutoff", "macro1", 0.4).modulate(fenv, "decay", "macro2", 0.4);
    b.tree
}

fn pluck_string() -> Tree {
    let mut b = Builder::new("Pluck String", DEFAULT_VOICES);
    let noise = b.add("noise", 0, 0, &[("color", 0.1), ("level", 1.0)]);
    let burst = b.add("vca", 0, 1, &[("gain", 0.0)]);
    let comb = b.add("delay", 0, 2, &[("track", 1.0), ("feedback", 0.99), ("damp", 0.25), ("mix", 1.0)]);
    let vca = b.add("vca", 0, 3, &[("gain", 0.0)]);
    let benv = b.add("adsr", 1, 0, &[("attack", 0.001), ("decay", 0.015), ("sustain", 0.0), ("release", 0.015), ("velocity", 0.8)]);
    let amp = b.add("adsr", 1, 1, &[("attack", 0.001), ("decay", 1.0), ("sustain", 1.0), ("release", 0.5), ("velocity", 0.3)]);
    b.modulate(burst, "gain", &module(benv), 1.0).modulate(vca, "gain", &module(amp), 1.0);
    b.modulate(comb, "damp", "macro1", 0.6).modulate(noise, "color", "macro2", 1.0);
    let echo = b.effect("fxdelay", 0, &[("time", 375.0), ("feedback", 0.35), ("mix", 0.25)]);
    b.modulate(echo, "mix", "macro3", 0.5);
    b.tree
}

fn fm_bell() -> Tree {
    let mut b = Builder::new("FM Bell", DEFAULT_VOICES);
    let mod_osc = b.add("osc", 0, 0, &[("wave", 0.0), ("tune", 21.686), ("level", 0.0)]);
    b.add("osc", 0, 1, &[("wave", 0.0), ("input", 1.0), ("pm", 1.0), ("level", 0.6)]);
    let vca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.001), ("decay", 3.0), ("sustain", 0.0), ("release", 2.0), ("velocity", 0.6)]);
    let index = b.add("adsr", 1, 1, &[("attack", 0.001), ("decay", 1.0), ("sustain", 0.05), ("release", 1.0), ("velocity", 0.8)]);
    b.modulate(vca, "gain", &module(amp), 1.0);
    b.modulate(mod_osc, "level", &module(index), 0.6).modulate(mod_osc, "level", "macro1", 0.4);
    b.modulate(mod_osc, "tune", "macro2", 0.125);
    b.macro_name(0, "Brightness").macro_name(1, "Ratio");
    let verb = b.effect("reverb", 0, &[("size", 0.75), ("mix", 0.3)]);
    b.modulate(verb, "mix", "macro3", 0.5).macro_name(2, "Reverb");
    b.tree
}

fn wobble_bass() -> Tree {
    let mut b = Builder::new("Wobble Bass", 4);
    b.add("osc", 0, 0, &[("wave", 2.0), ("level", 0.45)]);
    b.add("osc", 0, 1, &[("wave", 3.0), ("tune", -12.0), ("level", 0.35)]);
    let flt = b.add("filter", 0, 2, &[("cutoff", 350.0), ("reso", 0.6)]);
    b.add("drive", 0, 3, &[("drive", 0.35), ("level", 0.6)]);
    let vca = b.add("vca", 0, 4, &[("gain", 0.0)]);
    let lfo = b.add("lfo", 1, 0, &[("shape", 0.0), ("rate", 3.0)]);
    let amp = b.add("adsr", 1, 1, &[("attack", 0.002), ("decay", 0.2), ("sustain", 1.0), ("release", 0.08), ("velocity", 0.3)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(flt, "cutoff", &module(lfo), 0.35);
    b.modulate(lfo, "rate", "macro1", 0.4).modulate(flt, "cutoff", "macro2", 0.4);
    b.tree
}

fn fold_lead() -> Tree {
    let mut b = Builder::new("Fold Lead", 6);
    b.add("osc", 0, 0, &[("wave", 0.0), ("level", 0.7)]);
    let fold = b.add("drive", 0, 1, &[("drive", 0.25), ("fold", 0.5), ("level", 0.6)]);
    b.add("filter", 0, 2, &[("cutoff", 4500.0), ("reso", 0.15)]);
    let vca = b.add("vca", 0, 3, &[("gain", 0.0)]);
    let lfo = b.add("lfo", 1, 0, &[("shape", 1.0), ("rate", 0.25), ("retrig", 0.0)]);
    let amp = b.add("adsr", 1, 1, &[("attack", 0.01), ("decay", 0.5), ("sustain", 0.8), ("release", 0.4)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(fold, "fold", &module(lfo), 0.3);
    b.modulate(fold, "fold", "macro1", 0.5).modulate(fold, "drive", "macro2", 0.5);
    b.tree
}

fn noise_hat() -> Tree {
    let mut b = Builder::new("Noise Hat", 6);
    let flt = b.add("filter", 0, 1, &[("mode", 2.0), ("cutoff", 7000.0), ("reso", 0.3)]);
    let vca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.001), ("decay", 0.07), ("sustain", 0.0), ("release", 0.06), ("velocity", 0.8)]);
    b.add("noise", 0, 0, &[("level", 1.0)]);
    b.modulate(vca, "gain", &module(amp), 1.0);
    b.modulate(flt, "cutoff", "macro1", 0.2).modulate(amp, "decay", "macro2", 0.4);
    b.tree
}

fn random_pad() -> Tree {
    let mut b = Builder::new("Random Pad", DEFAULT_VOICES);
    b.add("osc", 0, 0, &[("wave", 2.0), ("fine", -9.0), ("level", 0.3)]);
    b.add("osc", 0, 1, &[("wave", 2.0), ("fine", 9.0), ("level", 0.3)]);
    b.add("osc", 0, 2, &[("wave", 1.0), ("tune", 12.0), ("level", 0.15)]);
    let flt = b.add("filter", 0, 3, &[("cutoff", 900.0), ("reso", 0.2)]);
    let vca = b.add("vca", 0, 4, &[("gain", 0.0)]);
    let pan = b.add("pan", 0, 5, &[]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.9), ("decay", 1.0), ("sustain", 0.8), ("release", 1.8), ("velocity", 0.3)]);
    let lfo = b.add("lfo", 1, 1, &[("rate", 0.15), ("retrig", 0.0)]);
    let rnd = b.add("random", 1, 2, &[]);
    b.modulate(vca, "gain", &module(amp), 1.0);
    b.modulate(flt, "cutoff", &module(lfo), 0.12).modulate(flt, "cutoff", &module(rnd), 0.12);
    b.modulate(pan, "pan", &module(rnd), 0.35);
    b.modulate(flt, "cutoff", "macro1", 0.4).modulate(amp, "attack", "macro2", -0.3);
    b.effect("chorus", 0, &[("rate", 0.3), ("depth", 0.6), ("mix", 0.4)]);
    let verb = b.effect("reverb", 1, &[("size", 0.85), ("mix", 0.35)]);
    b.modulate(verb, "mix", "macro3", 0.4);
    b.tree
}

fn cross_fm() -> Tree {
    let mut b = Builder::new("Cross FM", 6);
    let carrier = b.add("osc", 0, 0, &[("wave", 0.0), ("input", 1.0), ("pm", 1.0), ("level", 0.6)]);
    let vca = b.add("vca", 0, 1, &[("gain", 0.0)]);
    let mod_osc = b.add("osc", 1, 0, &[("wave", 0.0), ("tune", 12.0), ("level", 0.5)]);
    b.add("vca", 1, 1, &[("gain", 0.0)]);
    let amp = b.add("adsr", 2, 0, &[("attack", 0.002), ("decay", 1.2), ("sustain", 0.4), ("release", 0.5)]);
    let index = b.add("adsr", 2, 1, &[("attack", 0.001), ("decay", 0.4), ("sustain", 0.2), ("release", 0.4), ("velocity", 0.8)]);
    b.cable(carrier, mod_osc, 1.0);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(mod_osc, "level", &module(index), 0.5);
    b.modulate(mod_osc, "level", "macro1", 0.5).modulate(mod_osc, "tune", "macro2", 0.07);
    b.macro_name(0, "FM Amount").macro_name(1, "Ratio");
    b.tree
}

fn supersaw_lead() -> Tree {
    let mut b = Builder::new("Supersaw Lead", 1);
    b.set("playMode", Var::Int(LEGATO)).set("glide", Var::Double(f64::from(0.08f32)));
    let osc = b.add("osc", 0, 0, &[("wave", 2.0), ("unison", 7.0), ("spread", 22.0), ("level", 0.6)]);
    let flt = b.add("filter", 0, 1, &[("mode", 4.0), ("cutoff", 2500.0), ("reso", 0.35), ("track", 0.5)]);
    let vca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.004), ("decay", 0.6), ("sustain", 0.8), ("release", 0.25), ("velocity", 0.3)]);
    let fenv = b.add("adsr", 1, 1, &[("attack", 0.002), ("decay", 0.5), ("sustain", 0.3), ("release", 0.3), ("velocity", 0.5)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(flt, "cutoff", &module(fenv), 0.2);
    b.modulate(flt, "cutoff", "macro1", 0.4).modulate(osc, "spread", "macro2", 0.6).modulate(flt, "cutoff", "pressure", 0.25);
    b.macro_name(1, "Spread");
    b.effect("chorus", 0, &[("rate", 0.25), ("depth", 0.4), ("mix", 0.3)]);
    let echo = b.effect("fxdelay", 1, &[("time", 330.0), ("feedback", 0.3), ("mix", 0.2)]);
    b.modulate(echo, "mix", "macro3", 0.5);
    b.tree
}

fn pressure_pad() -> Tree {
    let mut b = Builder::new("Pressure Pad", DEFAULT_VOICES);
    let o1 = b.add("osc", 0, 0, &[("wave", 2.0), ("unison", 3.0), ("spread", 12.0), ("level", 0.4)]);
    let flt = b.add("filter", 0, 1, &[("cutoff", 500.0), ("reso", 0.3)]);
    let vca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.3), ("decay", 1.0), ("sustain", 0.9), ("release", 1.2), ("velocity", 0.2)]);
    let vib = b.add("lfo", 1, 1, &[("rate", 5.5), ("retrig", 0.0), ("amount", 0.0)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(flt, "cutoff", "pressure", 0.45).modulate(vca, "gain", "pressure", 0.2);
    b.modulate(o1, "fine", &module(vib), 0.1).modulate(vib, "amount", "pressure", 1.0);
    b.modulate(flt, "cutoff", "macro1", 0.4);
    b.effect("reverb", 0, &[("size", 0.8), ("mix", 0.3)]);
    b.tree
}

fn acid_bass() -> Tree {
    let mut b = Builder::new("Acid Bass", 1);
    b.set("playMode", Var::Int(LEGATO)).set("glide", Var::Double(f64::from(0.06f32)));
    b.add("osc", 0, 0, &[("wave", 2.0), ("level", 0.6)]);
    let flt = b.add("filter", 0, 1, &[("mode", 4.0), ("cutoff", 280.0), ("reso", 0.75), ("track", 0.3)]);
    let drv = b.add("drive", 0, 2, &[("drive", 0.3), ("level", 0.6)]);
    let vca = b.add("vca", 0, 3, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.002), ("decay", 0.3), ("sustain", 0.6), ("release", 0.05), ("velocity", 0.4)]);
    let fenv = b.add("adsr", 1, 1, &[("attack", 0.001), ("decay", 0.18), ("sustain", 0.0), ("release", 0.1), ("velocity", 0.7)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(flt, "cutoff", &module(fenv), 0.45);
    b.modulate(flt, "cutoff", "macro1", 0.4).modulate(flt, "reso", "macro2", 0.25).modulate(drv, "drive", "macro4", 0.6);
    let echo = b.effect("fxdelay", 0, &[("sync", SYNC_8TH_DOTTED), ("feedback", 0.35), ("mix", 0.15)]);
    b.modulate(echo, "mix", "macro3", 0.4);
    b.tree
}

fn arp_sparkle() -> Tree {
    let mut b = Builder::new("Arp Sparkle", 6);
    b.set("arp", Var::Int(ARP_UP)).set("arpRate", Var::Int(2)).set("arpOctaves", Var::Int(2)).set("arpGate", Var::Double(f64::from(0.5f32)));
    b.add("osc", 0, 0, &[("wave", 3.0), ("pw", 0.3), ("level", 0.4)]);
    b.add("osc", 0, 1, &[("wave", 2.0), ("tune", 12.0), ("level", 0.2)]);
    let flt = b.add("filter", 0, 2, &[("cutoff", 3000.0), ("reso", 0.3)]);
    let vca = b.add("vca", 0, 3, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.001), ("decay", 0.15), ("sustain", 0.2), ("release", 0.2), ("velocity", 0.5)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(flt, "cutoff", "macro1", 0.4);
    b.effect("fxdelay", 0, &[("sync", SYNC_8TH_DOTTED), ("feedback", 0.4), ("pingpong", 1.0), ("mix", 0.3)]);
    let verb = b.effect("reverb", 1, &[("size", 0.7), ("mix", 0.25)]);
    b.modulate(verb, "mix", "macro3", 0.4);
    b.tree
}

fn vowel_lead() -> Tree {
    let mut b = Builder::new("Vowel Lead", 1);
    b.set("playMode", Var::Int(LEGATO)).set("glide", Var::Double(f64::from(0.12f32)));
    b.add("osc", 0, 0, &[("wave", 2.0), ("unison", 3.0), ("spread", 10.0), ("level", 0.6)]);
    let vow = b.add("formant", 0, 1, &[("vowel", 0.0), ("reso", 0.6)]);
    let vca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.02), ("decay", 0.5), ("sustain", 0.9), ("release", 0.3)]);
    let lfo = b.add("lfo", 1, 1, &[("shape", 1.0), ("sync", SYNC_1_BAR), ("polarity", 1.0), ("retrig", 1.0)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(vow, "vowel", &module(lfo), 0.9).modulate(vow, "vowel", "macro1", 0.8);
    b.modulate(vow, "shift", "macro2", 0.3);
    b.macro_name(0, "Vowel").macro_name(1, "Formant Shift");
    b.effect("chorus", 0, &[("mix", 0.3)]);
    b.tree
}

fn metal_bell() -> Tree {
    let mut b = Builder::new("Metal Bell", DEFAULT_VOICES);
    b.add("osc", 0, 0, &[("wave", 0.0), ("level", 0.7)]);
    let ring = b.add("ring", 0, 1, &[("tune", 7.4), ("mix", 0.8)]);
    b.add("filter", 0, 2, &[("mode", 2.0), ("cutoff", 180.0)]);
    let vca = b.add("vca", 0, 3, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.001), ("decay", 2.5), ("sustain", 0.0), ("release", 1.5), ("velocity", 0.6)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(ring, "tune", "macro1", 0.1).modulate(ring, "mix", "macro2", -0.6);
    b.macro_name(0, "Ring Tune").macro_name(1, "Purity");
    b.effect("reverb", 0, &[("size", 0.8), ("mix", 0.3)]);
    b.tree
}

fn sub_bass() -> Tree {
    let mut b = Builder::new("Sub Bass", 1);
    b.set("playMode", Var::Int(MONO));
    b.add("osc", 0, 0, &[("wave", 0.0), ("level", 0.9)]);
    b.add("osc", 0, 1, &[("wave", 1.0), ("tune", 12.0), ("level", 0.15)]);
    let drv = b.add("drive", 0, 2, &[("drive", 0.2), ("level", 0.8)]);
    let vca = b.add("vca", 0, 3, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.003), ("decay", 0.5), ("sustain", 0.9), ("release", 0.1), ("velocity", 0.2)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(drv, "drive", "macro1", 0.6);
    b.tree
}

fn strings() -> Tree {
    let mut b = Builder::new("Strings", DEFAULT_VOICES);
    b.add("osc", 0, 0, &[("wave", 2.0), ("unison", 5.0), ("spread", 18.0), ("level", 0.5)]);
    let flt = b.add("filter", 0, 1, &[("cutoff", 2500.0), ("reso", 0.1)]);
    let vca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.6), ("decay", 1.0), ("sustain", 0.9), ("release", 1.2), ("velocity", 0.3)]);
    let fenv = b.add("adsr", 1, 1, &[("attack", 0.5), ("decay", 1.0), ("sustain", 0.8), ("release", 1.2), ("velocity", 0.0)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(flt, "cutoff", &module(fenv), 0.15);
    b.modulate(flt, "cutoff", "macro1", 0.3).modulate(amp, "attack", "macro2", -0.4);
    b.effect("chorus", 0, &[("rate", 0.3), ("depth", 0.5), ("mix", 0.4)]);
    b.effect("reverb", 1, &[("size", 0.8), ("mix", 0.3)]);
    b.tree
}

fn kick_drum() -> Tree {
    let mut b = Builder::new("Kick Drum", 4);
    let osc = b.add("osc", 0, 0, &[("wave", 0.0), ("tune", -24.0), ("level", 1.0)]);
    let drv = b.add("drive", 0, 1, &[("drive", 0.2), ("level", 0.8)]);
    let vca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.001), ("decay", 0.35), ("sustain", 0.0), ("release", 0.1), ("velocity", 0.5)]);
    let pitch = b.add("adsr", 1, 1, &[("attack", 0.001), ("decay", 0.06), ("sustain", 0.0), ("release", 0.06), ("velocity", 0.0)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(osc, "tune", &module(pitch), 0.45);
    b.modulate(pitch, "decay", "macro1", 0.3).modulate(drv, "drive", "macro2", 0.4).modulate(amp, "decay", "macro3", 0.3);
    b.macro_name(0, "Punch").macro_name(2, "Length");
    b.tree
}

fn snare() -> Tree {
    let mut b = Builder::new("Snare", 4);
    b.add("noise", 0, 0, &[("level", 0.8)]);
    b.add("filter", 0, 1, &[("mode", 1.0), ("cutoff", 1800.0), ("reso", 0.3)]);
    let nvca = b.add("vca", 0, 2, &[("gain", 0.0)]);
    let tone = b.add("osc", 1, 0, &[("wave", 1.0), ("tune", -12.0), ("level", 0.5)]);
    let tvca = b.add("vca", 1, 1, &[("gain", 0.0)]);
    let nenv = b.add("adsr", 2, 0, &[("attack", 0.001), ("decay", 0.15), ("sustain", 0.0), ("release", 0.12), ("velocity", 0.6)]);
    let tenv = b.add("adsr", 2, 1, &[("attack", 0.001), ("decay", 0.08), ("sustain", 0.0), ("release", 0.06), ("velocity", 0.6)]);
    b.modulate(nvca, "gain", &module(nenv), 1.0).modulate(tvca, "gain", &module(tenv), 1.0).modulate(tone, "tune", &module(tenv), 0.12);
    b.modulate(nenv, "decay", "macro1", 0.4).modulate(tone, "level", "macro2", 0.5);
    b.macro_name(0, "Snappy").macro_name(1, "Body");
    b.tree
}

fn organ() -> Tree {
    let mut b = Builder::new("Organ", DEFAULT_VOICES);
    b.add("osc", 0, 0, &[("wave", 0.0), ("level", 0.4)]);
    b.add("osc", 0, 1, &[("wave", 0.0), ("tune", 12.0), ("level", 0.3)]);
    let twelfth = b.add("osc", 0, 2, &[("wave", 0.0), ("tune", 19.0), ("level", 0.2)]);
    b.add("osc", 0, 3, &[("wave", 0.0), ("tune", 24.0), ("level", 0.15)]);
    let vca = b.add("vca", 0, 4, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.005), ("decay", 0.1), ("sustain", 1.0), ("release", 0.05), ("velocity", 0.0)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(twelfth, "level", "macro1", 0.5);
    b.macro_name(0, "Drawbar");
    b.effect("chorus", 0, &[("rate", 5.0), ("depth", 0.3), ("mix", 0.4)]);
    b.tree
}

fn lofi_keys() -> Tree {
    let mut b = Builder::new("Lo-Fi Keys", DEFAULT_VOICES);
    let mod_osc = b.add("osc", 0, 0, &[("wave", 0.0), ("tune", 12.0), ("level", 0.0)]);
    b.add("osc", 0, 1, &[("wave", 0.0), ("input", 1.0), ("pm", 1.0), ("level", 0.6)]);
    let crush = b.add("crush", 0, 2, &[("bits", 10.0), ("rate", 3.0), ("mix", 0.5)]);
    let vca = b.add("vca", 0, 3, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 0.001), ("decay", 1.5), ("sustain", 0.3), ("release", 0.4), ("velocity", 0.6)]);
    let index = b.add("adsr", 1, 1, &[("attack", 0.001), ("decay", 0.5), ("sustain", 0.1), ("release", 0.4), ("velocity", 0.8)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(mod_osc, "level", &module(index), 0.4);
    b.modulate(crush, "mix", "macro1", 0.5).modulate(mod_osc, "level", "macro2", 0.4);
    b.macro_name(0, "Lo-Fi").macro_name(1, "Bark");
    b.effect("chorus", 0, &[("rate", 0.8), ("depth", 0.4), ("mix", 0.35)]);
    b.tree
}

fn drone() -> Tree {
    let mut b = Builder::new("Drone", DEFAULT_VOICES);
    b.add("osc", 0, 0, &[("wave", 2.0), ("level", 0.35)]);
    b.add("osc", 0, 1, &[("wave", 2.0), ("fine", 7.0), ("tune", -12.0), ("level", 0.35)]);
    let flt = b.add("filter", 0, 2, &[("cutoff", 700.0), ("reso", 0.5)]);
    let vca = b.add("vca", 0, 3, &[("gain", 0.0)]);
    let amp = b.add("adsr", 1, 0, &[("attack", 2.0), ("decay", 1.0), ("sustain", 1.0), ("release", 3.0), ("velocity", 0.2)]);
    let lfo = b.add("lfo", 1, 1, &[("sync", SYNC_2_BARS), ("retrig", 0.0)]);
    b.modulate(vca, "gain", &module(amp), 1.0).modulate(flt, "cutoff", &module(lfo), 0.25).modulate(flt, "cutoff", "macro1", 0.4);
    b.effect("fxdelay", 0, &[("sync", 5.0), ("feedback", 0.5), ("mix", 0.25)]);
    b.effect("reverb", 1, &[("size", 0.95), ("mix", 0.45)]);
    b.tree
}

/// A factory patch: its name and what builds it.
pub type Preset = (&'static str, fn() -> Tree);

pub const PRESETS: [Preset; 22] = [
    ("Init", init),
    ("Basic Poly", basic_poly),
    ("Pluck String", pluck_string),
    ("FM Bell", fm_bell),
    ("Wobble Bass", wobble_bass),
    ("Fold Lead", fold_lead),
    ("Noise Hat", noise_hat),
    ("Random Pad", random_pad),
    ("Cross FM", cross_fm),
    ("Supersaw Lead", supersaw_lead),
    ("Pressure Pad", pressure_pad),
    ("Acid Bass", acid_bass),
    ("Arp Sparkle", arp_sparkle),
    ("Vowel Lead", vowel_lead),
    ("Metal Bell", metal_bell),
    ("Sub Bass", sub_bass),
    ("Strings", strings),
    ("Kick Drum", kick_drum),
    ("Snare", snare),
    ("Organ", organ),
    ("Lo-Fi Keys", lofi_keys),
    ("Drone", drone),
];

/// A fresh copy of factory patch `index` (clamped; 0 is the default patch).
pub fn create_preset(index: i32) -> Tree {
    PRESETS[index.clamp(0, PRESETS.len() as i32 - 1) as usize].1()
}
