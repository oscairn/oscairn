// SPDX-License-Identifier: AGPL-3.0-or-later
//! engine-audio-diff: a plan's audio (the rust_core_audio_* interface of engine_core.h), driven by random plans and blocks, and compared
//! bit for bit after every call with the recorded outputs (core/engine/tests/vectors/engine-audio.vec; samples with every NaN alike):
//! each step's input buffers after its mix, its output buffers after the guard, its and its buses' meters and activity counters, and the
//! graph's outputs. Plans change under it with their gains carried over (a played change); live gains move and jump. The plugins are
//! modeled: outputs from their inputs and noise, now and then a NaN, an infinity, a sample past outputBound, silence, a block not
//! rendered, its inputs written over (working in place).

use crate::audio::{Bus, Peaks};
use crate::bindings::*;
use crate::core_diff::Act;
use crate::vectors::{canonical, Tape, Xor};
use crate::*;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

const MAX_FRAMES: u32 = 128;
const HOSTS: u32 = 32;
const MAX_BUSES: u32 = 3;
const LIVE_GAINS: usize = 256;

struct Rng(Xor);
impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0.below(n)
    }
    fn unit(&mut self) -> f32 {
        (self.0.next() >> 40) as f32 / (1u32 << 24) as f32
    }
}

// A plan: steps by plugin (host), their channels, meters, activities, buses and connections.
#[derive(Clone)]
struct PStep {
    host: u32,
    ins: u32,
    outs: u32,
    metered: u32,
    peaks: bool,
    activity: bool,
    routes: Vec<oscairn_audio_route>,
    buses: Vec<(u32, u32)>,
}
#[derive(Clone)]
struct Plan {
    inputs: u32,
    channels: u32,
    steps: Vec<PStep>,
    outputs: Vec<oscairn_audio_route>,
}

// The plan's audio, and each plugin's meters and activities (kept across plans, as a node's).
struct Side {
    audio: *mut Audio,
    activities: Vec<Act>,
    peaks: Vec<Peaks>,
    outputs: Vec<f32>,
}
impl Drop for Side {
    fn drop(&mut self) {
        if !self.audio.is_null() {
            // SAFETY: made by rust_core_audio_new, freed once.
            unsafe { rust_core_audio_free(self.audio) };
        }
    }
}
impl Side {
    fn new() -> Side {
        let n = (HOSTS * (1 + MAX_BUSES)) as usize;
        Side { audio: std::ptr::null_mut(), activities: (0..n).map(|_| Act::new(-1.0, -1.0)).collect(), peaks: (0..n).map(|_| std::array::from_fn(|_| AtomicU32::new(0))).collect(), outputs: Vec::new() }
    }
    fn build(&mut self, plan: &Plan, ramp: u32) {
        let buses: Vec<Vec<Bus>> = plan
            .steps
            .iter()
            .map(|s| {
                s.buses
                    .iter()
                    .enumerate()
                    .map(|(b, &(offset, channels))| {
                        let k = (HOSTS * (1 + b as u32) + s.host) as usize;
                        Bus { offset, channels, peaks: Some(Shared::new(&self.peaks[k])), activity: Some(Shared::new(self.activities[k].get())) }
                    })
                    .collect()
            })
            .collect();
        let steps: Vec<oscairn_audio_step> = plan
            .steps
            .iter()
            .zip(&buses)
            .map(|(s, b)| oscairn_audio_step {
                host: (s.host as usize + 1) as *const _,
                inputs: s.ins,
                outputs: s.outs,
                metered: s.metered,
                peaks: if s.peaks { (&self.peaks[s.host as usize] as *const Peaks).cast_mut() } else { std::ptr::null_mut() },
                activity: if s.activity { self.activities[s.host as usize].core() } else { std::ptr::null_mut() },
                routes: s.routes.as_ptr(),
                route_count: s.routes.len() as u32,
                buses: b.as_ptr(),
                bus_count: b.len() as u32,
            })
            .collect();
        // SAFETY: the arrays, peaks and activities live until the audio is freed (they are the side's, or the plan's, which outlives the call).
        let next = unsafe { rust_core_audio_new(steps.as_ptr(), steps.len() as u32, plan.outputs.as_ptr(), plan.outputs.len() as u32, plan.inputs, plan.channels, MAX_FRAMES) };
        if !self.audio.is_null() {
            // SAFETY: two live audios, the old one freed once.
            unsafe {
                if ramp != 0 {
                    rust_core_audio_carry(next, self.audio, ramp);
                }
                rust_core_audio_free(self.audio);
            }
        }
        self.audio = next;
    }
}

fn connection(rng: &mut Rng, plan: &Plan, before: usize, to: u32) -> oscairn_audio_route {
    let mut r = oscairn_audio_route { source: -1, from: 0, to, gain: 1.0, live: [0; 4] };
    let mut sources: Vec<i32> = Vec::new();
    if plan.inputs != 0 {
        sources.push(-1);
    }
    for (i, s) in plan.steps.iter().enumerate().take(before) {
        if s.outs != 0 {
            sources.push(i as i32);
        }
    }
    if sources.is_empty() {
        return oscairn_audio_route { source: -2, from: 0, to: 0, gain: 0.0, live: [0; 4] };
    }
    r.source = sources[rng.below(sources.len() as u32) as usize];
    r.from = rng.below(if r.source < 0 { plan.inputs } else { plan.steps[r.source as usize].outs });
    let gains = [1.0f32, 1.0, 0.5, -0.7, 0.0, 2.5, rng.unit()];
    r.gain = gains[rng.below(7) as usize];
    if rng.below(3) == 0 {
        r.live[0] = (1 + rng.below(7)) as u8;
        for k in 1..4 {
            r.live[k] = if rng.below(3) != 0 { 0 } else { (1 + rng.below(7)) as u8 };
        }
    }
    r
}
fn connect(rng: &mut Rng, plan: &mut Plan, i: usize) {
    plan.steps[i].routes.clear();
    let ins = plan.steps[i].ins;
    let mut n = if ins != 0 { rng.below(2 * ins + 1) } else { 0 };
    while n > 0 {
        n -= 1;
        let to = rng.below(ins);
        let r = connection(rng, plan, i, to);
        if r.source > -2 {
            plan.steps[i].routes.push(r);
        }
    }
}
fn random_plan(rng: &mut Rng) -> Plan {
    let inputs = rng.below(5);
    let channels = 1 + rng.below(8);
    let mut plan = Plan { inputs, channels, steps: Vec::new(), outputs: Vec::new() };
    let mut ids: Vec<u32> = (0..HOSTS).collect();
    for h in (2..=HOSTS).rev() {
        let j = rng.below(h) as usize;
        ids.swap(h as usize - 1, j);
    }
    let n = 1 + rng.below(20);
    for (i, &host) in ids.iter().enumerate().take(n as usize) {
        let mut s = PStep { host, ins: rng.below(5), outs: rng.below(7), metered: 0, peaks: rng.below(5) != 0, activity: rng.below(6) != 0, routes: Vec::new(), buses: Vec::new() };
        s.metered = s.outs - if s.outs >= 4 && rng.below(4) == 0 { 4 } else { 0 }; // the ring-out channels, unmetered
        if s.outs != 0 && rng.below(4) == 0 {
            let k = 1 + rng.below(MAX_BUSES);
            for _ in 0..k {
                let o = rng.below(s.outs);
                let c = 1 + rng.below(s.outs - o);
                s.buses.push((o, c));
            }
        }
        plan.steps.push(s);
        connect(rng, &mut plan, i);
    }
    let mut n = rng.below(3 * plan.channels + 1);
    while n > 0 {
        n -= 1;
        let to = rng.below(plan.channels);
        let r = connection(rng, &plan, plan.steps.len(), to);
        if r.source > -2 {
            plan.outputs.push(r);
        }
    }
    plan
}
// A played change: gains moved, connections redone here and there, the same plugins.
fn change(rng: &mut Rng, mut plan: Plan) -> Plan {
    fn shift(rng: &mut Rng, routes: &mut [oscairn_audio_route]) {
        for r in routes {
            if rng.below(2) != 0 {
                r.gain = if rng.below(4) != 0 { rng.unit() * 2.0 } else { r.gain };
            }
        }
    }
    for i in 0..plan.steps.len() {
        if rng.below(6) == 0 {
            connect(rng, &mut plan, i);
        } else {
            shift(rng, &mut plan.steps[i].routes);
        }
    }
    shift(rng, &mut plan.outputs);
    if rng.below(5) == 0 {
        let to = rng.below(plan.channels);
        let r = connection(rng, &plan, plan.steps.len(), to);
        if r.source > -2 {
            plan.outputs.push(r);
        }
    }
    plan
}

fn run(seed: u32, blocks: u32, tape: &mut Tape) {
    tape.plan(seed, blocks);
    // NaNs as one pattern: samples and meters are compared as words.
    fn samples(tape: &mut Tape, words: impl Iterator<Item = u32>) {
        tape.see(&canonical(&words.collect::<Vec<_>>()));
    }
    let mut rng = Rng(Xor(0x9e37_79b9_7f4a_7c15u64.wrapping_mul(seed as u64 + 1)));
    let mut side = Side::new();
    let mut plan = random_plan(&mut rng);
    side.build(&plan, 0);
    let mut live_from = [1.0f32; LIVE_GAINS];
    let mut live_to = [1.0f32; LIVE_GAINS];
    let mut inputs: Vec<Vec<f32>> = vec![vec![0.0; MAX_FRAMES as usize]; 6];
    let mut rendered = vec![0.0f32; MAX_FRAMES as usize];
    let mut changed = 0;
    for block in 0..blocks {
        if block != 0 && (rng.below(150) == 0 || (block - changed < 4 && rng.below(3) == 0)) {
            // now and then another while the last one's gains ramp
            changed = block;
            let played = rng.below(4) != 0;
            plan = if played { change(&mut rng, plan) } else { random_plan(&mut rng) };
            let ramp = if played { 1 + rng.below(400) } else { 0 };
            side.build(&plan, ramp);
        }
        let frames = if rng.below(4) != 0 { MAX_FRAMES } else { 1 + rng.below(MAX_FRAMES) };
        for slot in 1..8 {
            live_from[slot] = live_to[slot];
            if rng.below(5) == 0 {
                live_to[slot] = if rng.below(5) != 0 { rng.unit() } else { 0.0 };
            }
            if rng.below(9) == 0 {
                live_from[slot] = live_to[slot];
            }
        }
        let ni = rng.below(plan.inputs + 2);
        let no = plan.channels + rng.below(3);
        let mut input: Vec<*const f32> = vec![std::ptr::null(); ni as usize];
        for c in 0..ni as usize {
            if rng.below(6) == 0 {
                continue;
            }
            for x in &mut inputs[c] {
                *x = rng.unit() * 2.0 - 1.0;
            }
            input[c] = inputs[c].as_ptr();
        }
        let null_extra = rng.below(2) != 0;
        side.outputs.clear();
        side.outputs.resize(no as usize * MAX_FRAMES as usize, 7.0); // what was there: silenced or mixed over
        let base = side.outputs.as_mut_ptr();
        // SAFETY: each channel's pointer is inside the `no` * MAX_FRAMES samples.
        let outs: Vec<*mut f32> = (0..no).map(|c| if c >= plan.channels && null_extra { std::ptr::null_mut() } else { unsafe { base.add(c as usize * MAX_FRAMES as usize) } }).collect();
        // SAFETY: a live audio; `ni` input and `no` output channel pointers (null allowed) of MAX_FRAMES samples.
        unsafe { rust_core_audio_begin(side.audio, input.as_ptr(), ni, outs.as_ptr(), no, frames) };
        for i in 0..plan.steps.len() {
            let step = &plan.steps[i];
            // SAFETY: a live audio and a step in it: its input and output channel buffers of MAX_FRAMES samples, the plugin's to use.
            let (ins, out) = unsafe {
                rust_core_audio_mix(side.audio, i as u32, std::ptr::null(), frames, live_from.as_ptr(), live_to.as_ptr());
                (rust_core_audio_buffers(side.audio, i as i32, false), rust_core_audio_buffers(side.audio, i as i32, true))
            };
            let chan = |p: *const *mut f32, c: u32| -> &'static mut [f32] {
                // SAFETY: channel `c` of a step's inputs or outputs, `frames` of its MAX_FRAMES samples.
                unsafe { std::slice::from_raw_parts_mut(*p.add(c as usize), frames as usize) }
            };
            for c in 0..step.ins {
                samples(tape, chan(ins, c).iter().map(|x| x.to_bits()));
            }
            // The plugin: from its inputs and noise; now and then a bad sample, silence, a block not rendered.
            for c in 0..step.outs {
                let kind = rng.below(60);
                for (f, sample) in rendered.iter_mut().enumerate().take(frames as usize) {
                    *sample = if kind < 8 {
                        if kind < 4 {
                            0.0
                        } else if kind < 6 {
                            -1e-6
                        } else {
                            1.5e-5
                        }
                    } else {
                        let from_input = if step.ins != 0 { chan(ins, c % step.ins)[f] * 0.5 } else { 0.0 };
                        from_input + rng.unit() - 0.5
                    };
                }
                if kind == 8 {
                    rendered[rng.below(frames) as usize] = f32::NAN;
                }
                if kind == 9 {
                    rendered[rng.below(frames) as usize] = f32::NEG_INFINITY;
                }
                if kind == 10 {
                    rendered[rng.below(frames) as usize] = 2e6;
                }
                chan(out, c).copy_from_slice(&rendered[..frames as usize]);
            }
            if rng.below(8) == 0 {
                for c in 0..step.ins {
                    chan(ins, c).fill(0.125); // a plugin working in place
                }
            }
            let processed = rng.below(12) != 0;
            let asleep = rng.below(3) == 0;
            let fade = if rng.below(4) != 0 { 48 } else { 1 + rng.below(300) };
            // SAFETY: a live audio and a step in it.
            unsafe { rust_core_audio_finish(side.audio, i as u32, frames, processed, asleep, fade) };
            for c in 0..step.outs {
                samples(tape, chan(out, c).iter().map(|x| x.to_bits()));
            }
            for b in 0..=MAX_BUSES {
                let k = (HOSTS * b + step.host) as usize;
                tape.see(side.activities[k].bytes());
                samples(tape, side.peaks[k].iter().map(|p| p.load(Relaxed)));
                if rng.below(7) == 0 {
                    for p in &side.peaks[k] {
                        p.store(0, Relaxed); // takePeaks
                    }
                }
            }
        }
        // SAFETY: a live audio; `no` output channel pointers of MAX_FRAMES samples.
        unsafe { rust_core_audio_mix(side.audio, plan.steps.len() as u32, outs.as_ptr(), frames, live_from.as_ptr(), live_to.as_ptr()) };
        for &o in &outs {
            if !o.is_null() {
                // SAFETY: a channel of `frames` samples, as above.
                samples(tape, unsafe { std::slice::from_raw_parts(o, frames as usize) }.iter().map(|x| x.to_bits()));
            }
        }
        tape.block();
    }
}

#[test]
fn a_plans_audio_gives_the_recorded_outputs() {
    let mut tape = Tape::open("engine-audio.vec");
    for p in 0..tape.plans() {
        let blocks = tape.blocks();
        run(p, blocks, &mut tape);
    }
}
