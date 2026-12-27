// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine (upstream/modular/mt_modular_engine.cpp): a patch built into a graph with one instance of each module per
//! voice, its voices, mono and legato play, the arpeggiator, the effects after the voices, and a 20 ms crossfade when
//! a structural edit swaps the graph. Everything the audio thread runs works in memory sized when the graph was built.
use crate::modules::{Context, Module, SUB_BLOCK};
use crate::patch::{self, jlimit, Desc, ModuleSpec, ParamSpec, Role};
use crate::tree::Tree;

const OUTPUT_HEADROOM: f32 = 0.3; // several voices at full level still fit
const END_FADE_SECONDS: f32 = 0.005; // once a voice's last envelope ends
const BEND_RANGE: f32 = 2.0; // semitones that are a bend source of 1
const NUM_MACROS: usize = 8;
const FIRST_SEED: u32 = 0x9E37_79B9;

/// The values every voice shares, read once a call.
#[derive(Clone, Copy)]
pub struct Globals {
    bend: f32,
    wheel: f32,
    macros: [f32; NUM_MACROS],
    bpm: f64,
}

#[derive(Clone, Copy, Default)]
struct Held {
    note: i32,
    velocity: f32,
}

#[derive(Default)]
struct Voice {
    modules: Vec<Module>,
    cur: Vec<f32>,
    prev: Vec<f32>,
    src: Vec<f32>,
    outputs: Vec<[f32; SUB_BLOCK]>,
    note: i32,
    pitch: f32,
    target: f32,
    velocity: f32,
    gate: bool,
    active: bool,
    fading: bool,
    fade: f32,
    age: u64,
}

struct Effect {
    spec: &'static ModuleSpec,
    first: usize,
    module: Module,
}

/// What the voices share: the graph's structure and its current values.
struct Shared {
    rate: f64,
    /// Each node's spec and first parameter in the flat list.
    nodes: Vec<(&'static ModuleSpec, usize)>,
    modulators: Vec<usize>,
    envelopes: Vec<usize>,
    /// Sources and processors top to bottom, and the column's Pan.
    columns: Vec<(Vec<usize>, Option<usize>)>,
    params: Vec<&'static ParamSpec>,
    route_begin: Vec<usize>,
    /// (source, depth index), grouped by parameter.
    routes: Vec<(usize, usize)>,
    modulated: Vec<usize>,
    /// Per node: (source node, amount index) of the cables into it.
    cables: Vec<Vec<(usize, usize)>>,
    feeds_cable: Vec<bool>,
    // Written by patch edits that change values only.
    base: Vec<f32>,
    depth: Vec<f32>,
    amount: Vec<f32>,
    play_mode: i32,
    glide: f32,
    arp_mode: i32,
    arp_rate: i32,
    arp_octaves: i32,
    arp_gate: f32,
    // The values a render uses, taken from the ones above when it starts.
    base_norm: Vec<f32>,
    base_real: Vec<f32>,
    depth_now: Vec<f32>,
    amount_now: Vec<f32>,
}

impl Shared {
    fn refresh(&mut self) {
        for p in 0..self.params.len() {
            let value = self.base[p];
            if value != self.base_norm[p] {
                self.base_norm[p] = value;
                self.base_real[p] = self.params[p].from_normal(value);
            }
        }
        self.depth_now.copy_from_slice(&self.depth);
        self.amount_now.copy_from_slice(&self.amount);
    }
    fn context(&self, v: &Voice, g: &Globals) -> Context {
        Context { rate: self.rate, note: v.pitch + g.bend, velocity: v.velocity, bpm: g.bpm }
    }
    fn evaluate(&self, v: &mut Voice) {
        v.cur.copy_from_slice(&self.base_real);
        for &p in &self.modulated {
            let mut n = self.base_norm[p];
            for &(source, depth) in &self.routes[self.route_begin[p]..self.route_begin[p + 1]] {
                n += self.depth_now[depth] * v.src[source];
            }
            v.cur[p] = self.params[p].from_normal(n);
        }
    }
    fn run_modulators(&self, v: &mut Voice, c: &Context, n: usize) {
        for &m in &self.modulators {
            let (spec, first) = self.nodes[m];
            v.src[patch::NUM_BUILTIN + m] = v.modules[m].modulate(c, &v.cur[first..first + spec.params.len()], n);
        }
    }
}

fn set_global_sources(v: &mut Voice, g: &Globals) {
    v.src[patch::MOD_WHEEL] = g.wheel;
    v.src[patch::BEND] = jlimit(-1.0, 1.0, g.bend / BEND_RANGE);
    v.src[patch::MACRO1..patch::MACRO1 + NUM_MACROS].copy_from_slice(&g.macros);
}

fn note_source(note: i32) -> f32 {
    jlimit(-1.0, 1.0, (note as f32 - 60.0) / 60.0)
}

fn release_voice(v: &mut Voice) {
    v.gate = false;
    v.src[patch::GATE] = 0.0;
    for m in &mut v.modules {
        m.note_off();
    }
}

fn free_voice(v: &mut Voice) {
    v.active = false;
    v.gate = false;
    v.fading = false;
    v.fade = 1.0;
    for m in &mut v.modules {
        m.reset();
    }
    for o in &mut v.outputs {
        *o = [0.0; SUB_BLOCK];
    }
}

fn start_voice(s: &Shared, v: &mut Voice, counter: &mut u64, note: i32, velocity: f32, steal: bool, g: &Globals) {
    // Glide only between the notes of one mono voice; a fresh note starts on pitch.
    if !steal || s.play_mode == patch::POLY || s.glide <= 0.0 {
        v.pitch = note as f32;
    }
    v.target = note as f32;
    v.note = note;
    v.velocity = velocity;
    v.gate = true;
    v.active = true;
    v.fading = false;
    v.fade = 1.0;
    *counter += 1;
    v.age = *counter;
    v.src[patch::VELOCITY] = velocity;
    v.src[patch::NOTE] = note_source(note);
    v.src[patch::GATE] = 1.0;
    v.src[patch::PRESSURE] = 0.0;
    set_global_sources(v, g);
    if !steal {
        v.cur.copy_from_slice(&s.base_real);
    }
    let c = s.context(v, g);
    for m in &mut v.modules {
        m.note_on(&c, steal);
    }
    s.run_modulators(v, &c, 0); // starting values, so the first sub-block does not ramp from stale ones
    s.evaluate(v);
    v.prev.copy_from_slice(&v.cur);
}

fn retarget(s: &Shared, v: &mut Voice, note: i32) {
    v.note = note;
    v.target = note as f32;
    v.src[patch::NOTE] = note_source(note);
    if s.glide <= 0.0 {
        v.pitch = note as f32;
    }
}

/// One sub-block of one voice, added into `l` and `r`.
fn render_voice(s: &Shared, v: &mut Voice, g: &Globals, l: &mut [f32], r: &mut [f32]) {
    let n = l.len();
    if v.pitch != v.target {
        // About 99% of the way in the glide time.
        let seconds = s.glide;
        v.pitch = if seconds <= 0.0 { v.target } else { v.target + (v.pitch - v.target) * (-4.6 * n as f32 / (seconds * s.rate as f32)).exp() };
        if (v.pitch - v.target).abs() < 1.0e-3 {
            v.pitch = v.target;
        }
    }
    set_global_sources(v, g);
    let c = s.context(v, g);
    s.run_modulators(v, &c, n);
    std::mem::swap(&mut v.prev, &mut v.cur);
    s.evaluate(v);

    let (mut mix_l, mut mix_r) = ([0f32; SUB_BLOCK], [0f32; SUB_BLOCK]);
    let mut buf = [0f32; SUB_BLOCK];
    for (nodes, pan) in &s.columns {
        buf[..n].fill(0.0);
        for &node in nodes {
            // A cable from a node already run this sub-block brings this sub-block; one further right the last.
            for &(from, amount) in &s.cables[node] {
                let amt = s.amount_now[amount];
                for (x, y) in buf[..n].iter_mut().zip(&v.outputs[from][..n]) {
                    *x += amt * *y;
                }
            }
            let (spec, first) = s.nodes[node];
            let range = first..first + spec.params.len();
            v.modules[node].process(&c, &v.prev[range.clone()], &v.cur[range], &mut buf[..n]);
            if s.feeds_cable[node] {
                v.outputs[node][..n].copy_from_slice(&buf[..n]);
                v.outputs[node][n..].fill(0.0);
            }
        }
        // Equal-power pan.
        let pan = pan.map_or(0.0, |p| v.cur[s.nodes[p].1]);
        let angle = (pan + 1.0) * std::f32::consts::PI * 0.25;
        let (gl, gr) = (angle.cos(), angle.sin());
        for i in 0..n {
            mix_l[i] += buf[i] * gl;
            mix_r[i] += buf[i] * gr;
        }
    }

    // A runaway patch (NaN, infinity) loses its voice rather than poisoning the mix.
    let bad = |x: &f32| !x.is_finite() || x.abs() > 32.0;
    if mix_l[..n].iter().any(bad) || mix_r[..n].iter().any(bad) {
        free_voice(v);
        return;
    }
    // The note ends once its gate is off and every envelope has finished (or there is none): a short fade, then free.
    if !v.gate && !v.fading {
        v.fading = !s.envelopes.iter().any(|&e| v.modules[e].is_active());
    }
    let fade_step = if v.fading { 1.0 / (END_FADE_SECONDS * s.rate as f32) } else { 0.0 };
    for i in 0..n {
        v.fade = (v.fade - fade_step).max(0.0);
        l[i] += mix_l[i] * v.fade;
        r[i] += mix_r[i] * v.fade;
    }
    if v.fading && v.fade <= 0.0 {
        free_voice(v);
    }
}

/// A patch built for playing.
pub struct Graph {
    key: String,
    s: Shared,
    effects: Vec<Effect>,
    effect_values: Vec<f32>,
    voices: Vec<Voice>,
    note_counter: u64,
    /// Mono modes: the notes held down, oldest first.
    held: [Held; 32],
    num_held: usize,
    /// The keys held, before the arpeggiator: what a rebuilt graph starts again.
    input_held: [f32; 128],
    arp_held: [Held; 32],
    num_arp_held: usize,
    arp_step: i32,
    arp_countdown: f64,
    arp_gate_left: f64,
    arp_sounding: i32,
    arp_starting: bool,
    arp_random: u32,
}

/// Calls `f(index, parameter, source, depth)` for each usable modulation in patch order: modules (an index into
/// `modules`), then effects (after them). Effects take only the sources every voice shares.
fn for_each_route(d: &Desc, mut f: impl FnMut(usize, usize, usize, f32)) {
    let n_modules = d.modules.len();
    for (i, node) in d.modules.iter().chain(&d.effects).enumerate() {
        let is_effect = i >= n_modules;
        for m in &node.mods {
            let Some(p) = node.spec.find_param(&m.param) else { continue };
            let mut source = patch::find_builtin_source(&m.source);
            if is_effect && source.is_some_and(|s| !patch::is_global_source(s)) {
                source = None;
            }
            if source.is_none() && !is_effect {
                if let Some(n) = patch::module_source(&m.source).and_then(|id| d.index_of(id)) {
                    if d.modules[n].spec.role == Role::Modulator {
                        source = Some(patch::NUM_BUILTIN + n);
                    }
                }
            }
            if let Some(source) = source {
                f(i, p, source, m.depth);
            }
        }
    }
}

/// Calls `f(target, source, amount)` for each usable cable in patch order: both ends audio modules, not the same.
fn for_each_cable(d: &Desc, mut f: impl FnMut(usize, usize, f32)) {
    let audio = |i: usize| d.modules[i].spec.role != Role::Modulator;
    for (i, m) in d.modules.iter().enumerate() {
        for c in &m.cables {
            if let Some(n) = patch::module_source(&c.source).and_then(|id| d.index_of(id)) {
                if n != i && audio(n) && audio(i) {
                    f(i, n, c.amount);
                }
            }
        }
    }
}

impl Graph {
    /// [main thread] Builds `d` at `rate`, drawing its random seeds from `seeds`.
    fn build(d: &Desc, rate: f64, seeds: &mut u32) -> Graph {
        let mut s = Shared {
            rate,
            nodes: Vec::new(),
            modulators: Vec::new(),
            envelopes: Vec::new(),
            columns: Vec::new(),
            params: Vec::new(),
            route_begin: Vec::new(),
            routes: Vec::new(),
            modulated: Vec::new(),
            cables: Vec::new(),
            feeds_cable: Vec::new(),
            base: Vec::new(),
            depth: Vec::new(),
            amount: Vec::new(),
            play_mode: patch::POLY,
            glide: 0.0,
            arp_mode: patch::ARP_OFF,
            arp_rate: 2,
            arp_octaves: 1,
            arp_gate: 0.5,
            base_norm: Vec::new(),
            base_real: Vec::new(),
            depth_now: Vec::new(),
            amount_now: Vec::new(),
        };
        let mut last_col = 0;
        for (i, m) in d.modules.iter().enumerate() {
            s.nodes.push((m.spec, s.params.len()));
            s.params.extend(m.spec.params.iter());
            if m.spec.role == Role::Modulator {
                s.modulators.push(i);
                continue;
            }
            if s.columns.is_empty() || m.col != last_col {
                s.columns.push((Vec::new(), None));
            }
            last_col = m.col;
            let column = s.columns.last_mut().expect("a column");
            column.0.push(i);
            if m.spec.type_ == "pan" {
                column.1 = Some(i);
            }
        }
        let num_module_params = s.params.len();
        let mut effects = Vec::new();
        for e in &d.effects {
            let mut module = Module::new(e.spec.kind, seeds);
            module.prepare(rate);
            effects.push(Effect { spec: e.spec, first: s.params.len(), module });
            s.params.extend(e.spec.params.iter());
        }

        // Routes, grouped by the parameter they modulate.
        let mut pending: Vec<(usize, usize, usize)> = Vec::new();
        for_each_route(d, |index, param, source, _| {
            let first = if index < d.modules.len() { s.nodes[index].1 } else { effects[index - d.modules.len()].first };
            pending.push((first + param, source, pending.len()));
        });
        s.cables = vec![Vec::new(); s.nodes.len()];
        s.feeds_cable = vec![false; s.nodes.len()];
        let mut num_cables = 0;
        for_each_cable(d, |target, source, _| {
            s.cables[target].push((source, num_cables));
            num_cables += 1;
            s.feeds_cable[source] = true;
        });
        pending.sort_by_key(|r| r.0); // stable
        let n = s.params.len();
        s.route_begin = vec![0; n + 1];
        for &(param, source, depth) in &pending {
            s.routes.push((source, depth));
            s.route_begin[param + 1] += 1;
        }
        for p in 0..n {
            if s.route_begin[p + 1] > 0 && p < num_module_params {
                s.modulated.push(p); // effects work out their own, once a block
            }
            s.route_begin[p + 1] += s.route_begin[p];
        }
        s.base = vec![0.0; n];
        s.depth = vec![0.0; pending.len()];
        s.amount = vec![0.0; num_cables];
        s.amount_now = vec![0.0; num_cables];
        s.base_norm = vec![-1.0; n]; // so the first refresh converts every knob, at its minimum too
        s.base_real = vec![0.0; n];
        s.depth_now = vec![0.0; pending.len()];
        let mut g = Graph {
            key: d.structure_key(),
            s,
            effect_values: vec![0.0; n],
            effects,
            voices: Vec::new(),
            note_counter: 0,
            held: [Held::default(); 32],
            num_held: 0,
            input_held: [0.0; 128],
            arp_held: [Held::default(); 32],
            num_arp_held: 0,
            arp_step: 0,
            arp_countdown: 0.0,
            arp_gate_left: 0.0,
            arp_sounding: -1,
            arp_starting: false,
            arp_random: 0x2545_F491,
        };
        g.write_values(d);
        g.s.refresh();

        let sources = patch::NUM_BUILTIN + g.s.nodes.len();
        for _ in 0..d.voices {
            let mut v = Voice { pitch: 60.0, target: 60.0, note: 60, fade: 1.0, ..Voice::default() };
            for &(spec, _) in &g.s.nodes {
                let mut m = Module::new(spec.kind, seeds);
                m.prepare(rate);
                v.modules.push(m);
            }
            v.cur = g.s.base_real.clone();
            v.prev = g.s.base_real.clone();
            v.src = vec![0.0; sources];
            v.outputs = vec![[0.0; SUB_BLOCK]; g.s.nodes.len()];
            g.voices.push(v);
        }
        if let Some(v) = g.voices.first() {
            g.s.envelopes = (0..g.s.nodes.len()).filter(|&n| v.modules[n].is_envelope()).collect();
        }
        g
    }

    fn write_values(&mut self, d: &Desc) {
        for (i, m) in d.modules.iter().enumerate() {
            let first = self.s.nodes[i].1;
            for (p, v) in m.values.iter().enumerate() {
                self.s.base[first + p] = m.spec.params[p].to_normal(*v);
            }
        }
        for (e, fx) in d.effects.iter().enumerate() {
            let first = self.effects[e].first;
            for (p, v) in fx.values.iter().enumerate() {
                self.s.base[first + p] = fx.spec.params[p].to_normal(*v);
            }
        }
        self.s.play_mode = d.play_mode;
        self.s.glide = d.glide;
        self.s.arp_mode = d.arp;
        self.s.arp_rate = d.arp_rate;
        self.s.arp_octaves = d.arp_octaves;
        self.s.arp_gate = d.arp_gate;
        let mut k = 0;
        for_each_route(d, |_, _, _, depth| {
            self.s.depth[k] = depth;
            k += 1;
        });
        let mut c = 0;
        for_each_cable(d, |_, _, amount| {
            self.s.amount[c] = amount;
            c += 1;
        });
    }

    /// [main thread] At a new rate: modules sized again, every voice freed.
    fn prepare(&mut self, rate: f64) {
        self.num_held = 0;
        self.reset_arp();
        self.input_held = [0.0; 128];
        self.s.rate = rate;
        for v in &mut self.voices {
            for m in &mut v.modules {
                m.prepare(rate);
            }
            free_voice(v);
        }
        for e in &mut self.effects {
            e.module.prepare(rate);
        }
    }

    fn reset_effects(&mut self) {
        for e in &mut self.effects {
            e.module.reset();
        }
    }

    fn start_note(&mut self, note: i32, velocity: f32, g: &Globals) {
        if !(0..128).contains(&note) {
            return;
        }
        self.input_held[note as usize] = velocity;
        if self.s.arp_mode != patch::ARP_OFF {
            self.arp_note_on(note, velocity);
        } else {
            self.play_note(note, velocity, g);
        }
    }

    fn release_note(&mut self, note: i32, g: &Globals) {
        if !(0..128).contains(&note) {
            return;
        }
        self.input_held[note as usize] = 0.0;
        if self.s.arp_mode != patch::ARP_OFF || self.num_arp_held > 0 {
            self.arp_note_off(note, g);
        } else {
            self.stop_note(note, g);
        }
    }

    /// A note into the voices, from a key or from the arpeggiator.
    fn play_note(&mut self, note: i32, velocity: f32, g: &Globals) {
        if self.voices.is_empty() {
            return;
        }
        if self.s.play_mode != patch::POLY {
            self.mono_note_on(note, velocity, g, self.s.play_mode == patch::LEGATO);
            return;
        }
        // A free voice, else the oldest released one, else the oldest.
        let mut pick = self.voices.iter().position(|v| !v.active);
        if pick.is_none() {
            for (i, v) in self.voices.iter().enumerate() {
                if !v.gate && pick.is_none_or(|p| v.age < self.voices[p].age) {
                    pick = Some(i);
                }
            }
        }
        if pick.is_none() {
            for (i, v) in self.voices.iter().enumerate() {
                if pick.is_none_or(|p| v.age < self.voices[p].age) {
                    pick = Some(i);
                }
            }
        }
        let v = &mut self.voices[pick.unwrap_or(0)];
        let steal = v.active;
        start_voice(&self.s, v, &mut self.note_counter, note, velocity, steal, g);
    }

    fn stop_note(&mut self, note: i32, g: &Globals) {
        if self.s.play_mode != patch::POLY && !self.voices.is_empty() {
            self.mono_note_off(note, g, self.s.play_mode == patch::LEGATO);
            return;
        }
        for v in &mut self.voices {
            if v.active && v.gate && v.note == note {
                release_voice(v);
            }
        }
    }

    // Mono and legato: one voice, the last note held wins, and letting it go goes back to the one before. Mono starts
    // the envelopes again on every change, legato only when no other note was held.
    fn mono_note_on(&mut self, note: i32, velocity: f32, g: &Globals, legato: bool) {
        self.remove_held(note);
        if self.num_held == self.held.len() {
            self.held.copy_within(1.., 0); // the oldest goes
            self.num_held -= 1;
        }
        self.held[self.num_held] = Held { note, velocity };
        self.num_held += 1;
        let v = &mut self.voices[0];
        if legato && v.active && v.gate {
            retarget(&self.s, v, note);
        } else {
            let steal = v.active;
            start_voice(&self.s, v, &mut self.note_counter, note, velocity, steal, g);
        }
    }

    fn mono_note_off(&mut self, note: i32, g: &Globals, legato: bool) {
        self.remove_held(note);
        let v = &mut self.voices[0];
        if !v.active || !v.gate || v.note != note {
            return; // a note underneath was let go
        }
        if self.num_held == 0 {
            release_voice(v);
            return;
        }
        let back = self.held[self.num_held - 1];
        if legato {
            retarget(&self.s, v, back.note);
        } else {
            start_voice(&self.s, v, &mut self.note_counter, back.note, back.velocity, true, g);
        }
    }

    fn remove_held(&mut self, note: i32) {
        self.num_held = remove(&mut self.held, self.num_held, note);
    }

    fn aftertouch(&mut self, note: i32, amount: f32) {
        for v in &mut self.voices {
            if v.active && v.note == note {
                v.src[patch::PRESSURE] = amount;
            }
        }
    }

    fn channel_pressure(&mut self, amount: f32) {
        for v in &mut self.voices {
            if v.active {
                v.src[patch::PRESSURE] = amount;
            }
        }
    }

    // The arpeggiator.
    fn arp_note_on(&mut self, note: i32, velocity: f32) {
        let starting = self.num_arp_held == 0;
        self.num_arp_held = remove(&mut self.arp_held, self.num_arp_held, note);
        if self.num_arp_held == self.arp_held.len() {
            self.arp_held.copy_within(1.., 0);
            self.num_arp_held -= 1;
        }
        self.arp_held[self.num_arp_held] = Held { note, velocity };
        self.num_arp_held += 1;
        // The first step waits for the next block, so a chord's notes (which come together, before it) are all in it.
        if starting {
            self.arp_step = 0;
            self.arp_countdown = 0.0;
            self.arp_starting = true;
        }
    }

    fn arp_note_off(&mut self, note: i32, g: &Globals) {
        self.num_arp_held = remove(&mut self.arp_held, self.num_arp_held, note);
        if self.num_arp_held == 0 {
            self.arp_stop(g);
        }
    }

    fn arp_stop(&mut self, g: &Globals) {
        if self.arp_sounding >= 0 {
            self.stop_note(self.arp_sounding, g);
        }
        self.arp_sounding = -1;
        self.num_arp_held = 0;
    }

    fn arp_step_samples(&self, g: &Globals) -> f64 {
        (60.0 / g.bpm.max(1.0) * patch::arp_rate_beats(self.s.arp_rate) * self.s.rate).max(1.0)
    }

    fn arp_next(&mut self) -> Held {
        // The pattern: the held notes (sorted, unless As Played) once per octave.
        let mut notes = [Held::default(); 32];
        let n_held = self.num_arp_held;
        notes[..n_held].copy_from_slice(&self.arp_held[..n_held]);
        let mode = self.s.arp_mode;
        if mode != patch::ARP_AS_PLAYED {
            notes[..n_held].sort_unstable_by_key(|h| h.note); // the notes differ, so any sort agrees
        }
        let mut pattern = [Held::default(); 128];
        let mut n = 0usize;
        for o in 0..self.s.arp_octaves {
            for h in &notes[..n_held] {
                if n < pattern.len() && h.note + 12 * o < 128 {
                    pattern[n] = Held { note: h.note + 12 * o, velocity: h.velocity };
                    n += 1;
                }
            }
        }
        if n == 0 {
            return Held { note: -1, velocity: 0.0 };
        }
        let n = n as i32;
        let index = match mode {
            patch::ARP_DOWN => n - 1 - self.arp_step % n,
            patch::ARP_UP_DOWN => {
                let cycle = (2 * n - 2).max(1); // no repeated top or bottom note
                let p = self.arp_step % cycle;
                if p < n {
                    p
                } else {
                    cycle - p
                }
            }
            patch::ARP_RANDOM => {
                self.arp_random ^= self.arp_random << 13;
                self.arp_random ^= self.arp_random >> 17;
                self.arp_random ^= self.arp_random << 5;
                (self.arp_random % n as u32) as i32
            }
            _ => self.arp_step % n,
        };
        self.arp_step = self.arp_step.wrapping_add(1);
        pattern[index.clamp(0, n - 1) as usize]
    }

    fn arp_step_now(&mut self, g: &Globals) {
        let next = self.arp_next();
        if next.note < 0 {
            return;
        }
        let previous = self.arp_sounding;
        if previous == next.note {
            self.stop_note(previous, g); // the same note again: a new attack
        }
        // The new note starts before the old one stops, so legato and glide join them.
        self.play_note(next.note, next.velocity, g);
        if previous >= 0 && previous != next.note {
            self.stop_note(previous, g);
        }
        let step = self.arp_step_samples(g);
        self.arp_sounding = next.note;
        self.arp_gate_left = step * f64::from(self.s.arp_gate);
        self.arp_countdown += step;
    }

    /// Samples until the arpeggiator's next event, or `n` if none comes sooner.
    fn arp_samples_to_event(&self, n: usize) -> usize {
        let mut next = n as f64;
        if self.num_arp_held > 0 && self.arp_countdown < next {
            next = self.arp_countdown;
        }
        if self.arp_sounding >= 0 && self.arp_gate_left > 0.0 && self.arp_gate_left < next {
            next = self.arp_gate_left;
        }
        (next.ceil() as i64).clamp(1, n as i64) as usize
    }

    fn arp_advance(&mut self, samples: usize, g: &Globals) {
        if self.s.arp_mode == patch::ARP_OFF {
            if self.arp_sounding >= 0 || self.num_arp_held > 0 {
                self.arp_stop(g); // switched off while playing
            }
            return;
        }
        if self.arp_sounding >= 0 && self.arp_gate_left > 0.0 {
            self.arp_gate_left -= samples as f64;
            if self.arp_gate_left <= 0.0 && self.s.arp_gate < 1.0 {
                self.stop_note(self.arp_sounding, g);
                self.arp_sounding = -1;
            }
        }
        if self.num_arp_held == 0 {
            return;
        }
        self.arp_countdown -= samples as f64;
        if self.arp_countdown <= 0.0 {
            self.arp_step_now(g);
        }
    }

    fn reset_arp(&mut self) {
        self.arp_countdown = 0.0;
        self.arp_gate_left = 0.0;
        self.num_arp_held = 0;
        self.arp_sounding = -1;
        self.arp_step = 0;
        self.arp_starting = false;
    }

    fn release_all(&mut self) {
        self.input_held = [0.0; 128];
        self.num_held = 0;
        self.reset_arp();
        for v in &mut self.voices {
            if v.active && v.gate {
                release_voice(v);
            }
        }
    }

    fn free_all(&mut self) {
        for v in &mut self.voices {
            free_voice(v);
        }
    }

    fn active(&self) -> bool {
        self.num_arp_held > 0 || self.arp_sounding >= 0 || self.arp_starting || self.voices.iter().any(|v| v.active)
    }

    /// Writes `l` and `r` (as long as each other).
    fn render(&mut self, l: &mut [f32], r: &mut [f32], g: &Globals) {
        let n = l.len();
        self.s.refresh();
        l.fill(0.0);
        r.fill(0.0);
        if self.arp_starting {
            self.arp_starting = false;
            if self.num_arp_held > 0 && self.s.arp_mode != patch::ARP_OFF {
                self.arp_step_now(g);
            }
        }
        // The block is split where the arpeggiator steps, so its notes land on time.
        let mut done = 0;
        while done < n {
            let len = if self.s.arp_mode != patch::ARP_OFF || self.arp_sounding >= 0 { self.arp_samples_to_event(n - done) } else { n - done };
            for v in &mut self.voices {
                let mut start = done;
                while start < done + len && v.active {
                    let end = (start + SUB_BLOCK).min(done + len);
                    render_voice(&self.s, v, g, &mut l[start..end], &mut r[start..end]);
                    start += SUB_BLOCK;
                }
            }
            done += len;
            self.arp_advance(len, g);
        }
        self.render_effects(l, r, g);
    }

    fn render_effects(&mut self, l: &mut [f32], r: &mut [f32], g: &Globals) {
        // Effects run every block, voices or not, so their tails ring out.
        if self.effects.is_empty() {
            return;
        }
        let c = Context { rate: self.s.rate, note: 60.0, velocity: 1.0, bpm: g.bpm };
        let mut global = [0f32; patch::NUM_BUILTIN];
        global[patch::MOD_WHEEL] = g.wheel;
        global[patch::BEND] = jlimit(-1.0, 1.0, g.bend / BEND_RANGE);
        global[patch::MACRO1..].copy_from_slice(&g.macros);
        for e in &mut self.effects {
            let range = e.first..e.first + e.spec.params.len();
            for p in range.clone() {
                let mut n = self.s.base_norm[p];
                for &(source, depth) in &self.s.routes[self.s.route_begin[p]..self.s.route_begin[p + 1]] {
                    n += self.s.depth_now[depth] * global[source];
                }
                self.effect_values[p] = self.s.params[p].from_normal(n);
            }
            e.module.process_stereo(&c, &self.effect_values[range], l, r);
        }
    }
}

/// `std::remove_if` of `note` from the first `n` held: the new count, order kept.
fn remove(held: &mut [Held; 32], n: usize, note: i32) -> usize {
    let mut k = 0;
    for i in 0..n {
        if held[i].note != note {
            held[k] = held[i];
            k += 1;
        }
    }
    k
}

/// The C++ `ModularEngine`: eight macros and a level, the patch's graph, and the one being crossfaded out.
pub struct Engine {
    graph: Graph,
    /// Kept for the crossfade; dropped only on the main thread, when the next graph comes.
    previous: Option<Graph>,
    crossfade_remaining: i32,
    crossfade_length: i32,
    rate: f64,
    seeds: u32,
    macros: [f32; NUM_MACROS],
    level: f32,
    bend: f32,
    wheel: f32,
    tempo: f64,
    last_gain: f32,
    /// How many graphs were built (tests).
    pub builds: u32,
}

impl Engine {
    pub fn new(patch: &Tree) -> Engine {
        let mut seeds = FIRST_SEED;
        let rate = 48000.0;
        let graph = Graph::build(&Desc::from_tree(patch), rate, &mut seeds);
        Engine {
            graph,
            previous: None,
            crossfade_remaining: 0,
            crossfade_length: 1,
            rate,
            seeds,
            macros: [0.0; NUM_MACROS],
            level: 0.7,
            bend: 0.0,
            wheel: 0.0,
            tempo: 120.0,
            last_gain: 0.0,
            builds: 1,
        }
    }

    fn globals(&self) -> Globals {
        Globals { bend: self.bend, wheel: self.wheel, macros: self.macros, bpm: self.tempo }
    }

    /// [main thread] At `rate`: held notes let go, voices and effects cleared.
    pub fn prepare(&mut self, rate: f64) {
        self.rate = if rate > 0.0 { rate } else { 48000.0 };
        if self.graph.s.rate != self.rate {
            self.graph.prepare(self.rate);
        } else {
            self.graph.release_all();
            self.graph.free_all();
            self.graph.reset_effects();
        }
        self.crossfade_remaining = 0;
    }

    pub fn reset(&mut self) {
        self.crossfade_remaining = 0;
        self.graph.free_all();
        self.graph.reset_effects();
        self.graph.reset_arp();
        self.graph.num_held = 0;
    }

    pub fn note_on(&mut self, note: i32, velocity: f32) {
        let g = self.globals();
        self.graph.start_note(note, jlimit(0.0, 1.0, velocity), &g);
    }
    pub fn note_off(&mut self, note: i32) {
        let g = self.globals();
        self.graph.release_note(note, &g);
    }
    pub fn aftertouch(&mut self, note: i32, amount: f32) {
        self.graph.aftertouch(note, jlimit(0.0, 1.0, amount));
    }
    pub fn channel_pressure(&mut self, amount: f32) {
        self.graph.channel_pressure(jlimit(0.0, 1.0, amount));
    }
    pub fn all_notes_off(&mut self) {
        self.graph.release_all();
    }
    pub fn pitch_bend(&mut self, semitones: f32) {
        self.bend = semitones;
    }
    pub fn mod_wheel(&mut self, amount: f32) {
        self.wheel = jlimit(0.0, 1.0, amount);
    }
    pub fn set_tempo(&mut self, bpm: f64) {
        if bpm.is_finite() && bpm > 0.0 {
            self.tempo = bpm.clamp(1.0, 1000.0); // a huge tempo overflows f32 in the synced rates
        }
    }
    /// Macros 0 to 7, then the level.
    pub fn set_param(&mut self, index: usize, value: f32) {
        if index < NUM_MACROS {
            self.macros[index] = jlimit(0.0, 1.0, value);
        } else if index == NUM_MACROS {
            self.level = jlimit(0.0, 1.0, value);
        }
    }

    /// Whether anything can still sound: a voice, a held or stepping arpeggio, or a graph fading out.
    pub fn busy(&self) -> bool {
        self.graph.active() || (self.crossfade_remaining > 0 && self.previous.is_some())
    }

    pub fn has_effects(&self) -> bool {
        !self.graph.effects.is_empty()
    }

    /// The silence the effects can hold, in series, before their last sound comes out, in frames.
    pub fn effect_tail(&self) -> usize {
        self.graph.effects.iter().map(|e| e.module.tail_frames()).sum()
    }

    /// Writes `l` and `r` (as long as each other).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        if n == 0 {
            return;
        }
        let g = self.globals();
        self.graph.render(l, r, &g);
        // The old graph's short release plays on while the new one fades in.
        let (mut old_l, mut old_r) = ([0f32; 128], [0f32; 128]);
        let mut offset = 0;
        while let Some(previous) = self.previous.as_mut().filter(|_| self.crossfade_remaining > 0 && offset < n) {
            let m = 128.min(n - offset).min(self.crossfade_remaining as usize);
            previous.render(&mut old_l[..m], &mut old_r[..m], &g);
            for i in 0..m {
                let old = self.crossfade_remaining as f32 / self.crossfade_length as f32;
                self.crossfade_remaining -= 1;
                l[offset + i] = old * old_l[i] + (1.0 - old) * l[offset + i];
                r[offset + i] = old * old_r[i] + (1.0 - old) * r[offset + i];
            }
            offset += m;
        }
        // The output level, ramped across the block.
        let target = self.level * OUTPUT_HEADROOM;
        let step = (target - self.last_gain) / n as f32;
        for ch in [&mut *l, &mut *r] {
            let mut gain = self.last_gain;
            for x in ch.iter_mut() {
                gain += step;
                *x *= gain;
            }
        }
        self.last_gain = target;
    }

    /// [main thread] A new patch. Values alone change in place; anything else builds a new graph, starts the held
    /// notes in it and crossfades from the old one.
    pub fn set_patch(&mut self, patch: &Tree) {
        let d = Desc::from_tree(patch);
        let key = d.structure_key();
        let g = self.globals();
        if self.graph.key == key {
            let mode_changed = self.graph.s.play_mode != d.play_mode;
            let arp_changed = self.graph.s.arp_mode != d.arp;
            let held = self.graph.input_held;
            if mode_changed || arp_changed {
                self.graph.release_all();
            }
            self.graph.write_values(&d);
            if arp_changed && !mode_changed {
                self.graph.s.refresh();
                for (n, &v) in held.iter().enumerate() {
                    if v > 0.0 {
                        self.graph.start_note(n as i32, v, &g);
                    }
                }
            }
            return;
        }
        let mut fresh = Graph::build(&d, self.rate, &mut self.seeds);
        fresh.s.refresh();
        for (n, &v) in self.graph.input_held.iter().enumerate() {
            if v > 0.0 {
                fresh.start_note(n as i32, v, &g); // held notes keep playing through the new patch
            }
        }
        self.graph.release_all();
        let old = std::mem::replace(&mut self.graph, fresh);
        self.previous = Some(old); // and the one before is dropped here, on this thread
        self.crossfade_length = ((self.rate * 0.02) as i32).max(1);
        self.crossfade_remaining = self.crossfade_length;
        self.builds += 1;
    }

    /// Voices sounding (tests).
    pub fn active_voices(&self) -> usize {
        self.graph.voices.iter().filter(|v| v.active).count()
    }
}
