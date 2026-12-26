// SPDX-License-Identifier: AGPL-3.0-or-later
//! control_source.cpp on the Rust Session: RFC 0011's controls driven by a plugin's param-target lane (RFC 0002), flattened
//! into the graph at commit, so each parameter under a control moves at the lane's own samples. The fixture's instrument
//! plays exactly its gain (its modulation added) while a note is held, so its output is the parameter at every sample. The
//! LFO's lane, and a knob, reach a relative target as CLAP modulation, which no saved file holds and which leaves the
//! parameter's value be; a parameter that takes none gets the summed value. In the engine, in workers and in plugin hosts.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{
    Assignment, AssignmentKind, ChainPlace, ControlGroup, ControlInput, ControlInputKind, Curve, DeviceRule, EndpointKind, InputKind, Launch, MacroTarget, MidiEndpoint,
    PartInput, PartMidiOut, RecordTap, RecordWhen, SceneCurve, SplitKind, TapKind, TargetKind, GRAPH_INPUT, GRAPH_OUTPUT,
};
use oscairn_control::Session;
use oscairn_engine_core::graph::{Connection, Port};
use oscairn_engine_core::Event;
use std::path::Path;

const RATE: f64 = 48000.0;
const BLOCK: usize = 256;
const GAIN: u32 = 7;
/// A sixteenth at 120 BPM, and its gate, in samples.
const STEP: usize = 6000;
const GATE: usize = 3000;
/// The step sequencer's Lock A values.
const LOCKS: [f64; 16] = [0.8, 0.2, 0.5, 0.35, 0.8, 0.2, 0.5, 0.35, 0.65, 0.15, 0.4, 0.25, 0.65, 0.15, 0.4, 0.25];
/// The LFO's parameters.
const LFO_RATE: u32 = 1;
const LFO_SHAPE: u32 = 4;
const LFO_DEPTH: u32 = 5;
const SINE: u8 = 0;
const TRIANGLE: u8 = 1;
const SQUARE: u8 = 3;

/// Blocks are compared sample for sample, rendered as fast as they run: no notes given up for load, and time for each.
fn begin(name: &str) -> Res<Home> {
    let home = Home::new(name)?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    Ok(home)
}
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}
/// A Session with two outputs, Main and B.
fn two_outputs(frames: usize) -> Res<Rig> {
    let ports = vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }];
    let folders = session(frames)?.bundled_plugins().to_vec();
    let mut s = Session::with_layout(RATE, frames as u32, Vec::new(), ports)?;
    s.set_bundled_plugins(folders);
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
/// A node's left channel alone to an output's channel.
fn wire(s: &mut Rig, node: u32, port: u32, channel: u32) -> Res {
    s.connect_route(&Connection { from: (node, 0, 0), to: (GRAPH_OUTPUT, port, channel), channels: 1, gain: 1.0, live: [0; 4] })
}
/// Main's and B's left channels, then their right ones, from sample `start` of what the Session has played.
struct Take {
    start: usize,
    out: [Vec<f32>; 4],
}
impl Take {
    fn at(&self, output: usize, sample: usize) -> f64 {
        self.out.get(output).and_then(|o| o.get(sample - self.start)).map_or(f64::NAN, |&v| f64::from(v))
    }
    fn first(&self, output: usize) -> f64 {
        self.at(output, self.start)
    }
    fn end(&self) -> usize {
        self.start + self.out.iter().map(Vec::len).min().unwrap_or(0)
    }
}
/// `seconds` in blocks of `block`; `note`: a key down at the first sample.
fn render(s: &mut Rig, block: usize, position: &mut usize, seconds: f64, note: bool) -> Res<Take> {
    let mut take = Take { start: *position, out: Default::default() };
    let down = [Event::midi(0x90, 60, 100, 0)];
    for i in 0..((seconds * RATE) as usize).div_ceil(block) {
        s.service()?;
        let mut out = [(); 4].map(|()| vec![0f32; block]);
        let [l, r, bl, br] = &mut out;
        let events: &[Event] = if note && i == 0 { &down } else { &[] };
        assert!(s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr(), bl.as_mut_ptr(), br.as_mut_ptr()], block as u32, events, &[], &[]), "the block renders");
        for (whole, o) in take.out.iter_mut().zip([0, 2, 1, 3]) {
            whole.extend(out.get(o).into_iter().flatten());
        }
        *position += block;
    }
    Ok(take)
}
/// The steps the take holds whole: each one's first sample and its lock.
fn steps(take: &Take) -> impl Iterator<Item = (usize, f64)> + '_ {
    (take.start.div_ceil(STEP)..).map_while(|k| (k * STEP + GATE <= take.end()).then(|| (k * STEP, LOCKS.iter().cycle().nth(k % LOCKS.len()).copied().unwrap_or(0.0))))
}
/// Every whole step, from its first sample to its gate's last: A at a(lock), B at b(lock), silent before.
fn follows(take: &Take, a: fn(f64) -> f64, b: fn(f64) -> f64, what: &str) {
    let mut checked = 0;
    for (at, lock) in steps(take) {
        for (output, expected) in [(0, a(lock)), (1, b(lock))] {
            for sample in [at, at + GATE - 1] {
                assert!(near(take.at(output, sample), expected), "{what}: sample {sample} of output {output} is {}, not {expected}", take.at(output, sample));
            }
            assert!(at == take.start || take.at(output, at - 1) == 0.0, "{what}: silent before {at}");
        }
        checked += 1;
    }
    assert!(checked >= 5, "{what}: {checked} steps");
}
fn gain_of(node: u32, start: f64, end: f64, relative: bool) -> MacroTarget {
    MacroTarget { node, param: GAIN, start, end, relative, ..MacroTarget::default() }
}
/// A sequencer playing two fixtures, A to Main and B to its own output, and a control over both gains, B's reversed.
fn sequenced(sequencer: &str, fixture: &str) -> Res<(Rig, [u32; 3], u32)> {
    let mut s = two_outputs(BLOCK)?;
    let (seq, a, b) = (s.add("seq", sequencer, "")?, s.add("a", fixture, "")?, s.add("b", fixture, "")?);
    for (port, node) in [(0, a), (1, b)] {
        s.connect_notes(seq, node)?;
        wire(&mut s, node, port, 0)?;
    }
    let control = s.add_macro("Lock", 0)?;
    s.set_macro_targets(control, &[gain_of(a, 0.2, 0.6, false), gain_of(b, 0.6, 0.2, false)])?;
    s.commit()?;
    Ok((s, [seq, a, b], control))
}

/// The LFO's rate is a position on its log scale, 0.01 Hz to 1,357 Hz.
fn rate_position(hz: f64) -> f64 {
    (hz / 0.01).ln() / (1357.0f64 / 0.01).ln()
}
fn rate_hz(position: f64) -> f64 {
    0.01 * (1357.0f64 / 0.01).powf(position)
}
/// Its points come every 32 samples, closer at high rates to keep 16 a cycle.
fn spacing(hz: f64) -> usize {
    (RATE / (rate_hz(rate_position(hz)) * 16.0) + 1e-6).floor().clamp(1.0, 32.0) as usize
}
/// The LFO's points over `samples`: each one's sample and the shape there, -1..1.
fn points(shape: u8, hz: f64, samples: usize) -> Vec<(usize, f64)> {
    let step = rate_hz(rate_position(hz)) / RATE;
    let (mut phase, mut out) = (0.0f64, Vec::new());
    for n in 0..samples {
        if n % spacing(hz) == 0 {
            let triangle = if phase < 0.5 { 4.0 * phase - 1.0 } else { 3.0 - 4.0 * phase };
            out.push((n, if shape == TRIANGLE { triangle } else { (std::f64::consts::TAU * phase).sin() }));
        }
        phase += step;
        if phase >= 1.0 {
            phase -= phase.floor();
        }
    }
    out
}
/// The LFO, `count` fixtures held to Main, B and then their right channels, and a control at 0.5 with the LFO's lane as its
/// source and targets `a` and `b` in turn: (Session, LFO, the fixtures).
#[allow(clippy::too_many_arguments)] // the LFO, then its two targets
fn modulated(lfo: &str, fixture: &str, frames: usize, shape: u8, hz: f64, count: u32, a: &MacroTarget, b: &MacroTarget) -> Res<(Rig, u32, Vec<u32>)> {
    let mut s = two_outputs(frames)?;
    let l = s.add("lfo", lfo, "")?;
    for (param, value) in [(LFO_RATE, rate_position(hz)), (LFO_SHAPE, f64::from(shape)), (LFO_DEPTH, 0.5)] {
        s.set_parameter(l, param, value)?;
    }
    let (mut nodes, mut targets) = (Vec::new(), Vec::new());
    for i in 0..count {
        let node = s.add(["a", "b", "c", "d"].get(i as usize).ok_or("four at most")?, fixture, "")?;
        s.connect_notes(GRAPH_INPUT, node)?;
        wire(&mut s, node, i % 2, i / 2)?;
        targets.push(MacroTarget { node, param: GAIN, ..if i % 2 == 0 { a } else { b }.clone() });
        nodes.push(node);
    }
    let control = s.add_macro("LFO", 0)?;
    s.set_macro_targets(control, &targets)?;
    s.set_macro_source(control, l, 0)?;
    s.commit()?;
    s.set_macro(control, 0.5)?;
    Ok((s, l, nodes))
}
fn swings() -> (MacroTarget, MacroTarget) {
    (gain_of(0, 0.3, 0.7, true), gain_of(0, 0.7, 0.3, true))
}

#[test]
fn a_lane_drives_a_control_as_a_knob_would() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-set")?;
    let up: fn(f64) -> f64 = |x| 0.2 + 0.4 * x;
    let down: fn(f64) -> f64 = |x| 0.6 - 0.4 * x;
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        for block in [BLOCK, 37] {
            let (mut s, [seq, a, _], control) = sequenced(&sequencer, &fixture)?;
            s.set_macro_source(control, seq, 0)?;
            s.commit()?;
            assert_eq!(s.macros().first().map(|m| (m.source_node, m.source_lane)), Some((seq, 0)));
            s.set_playing(true);
            let mut at = 0;
            follows(&render(&mut s, block, &mut at, 1.0, false)?, up, down, &format!("{name}, blocks of {block}"));
            // A knob's relative target on A adds to it: +0.1 at full. Moving it is no edit, so no commit.
            let knob = s.add_macro("Knob", 0)?;
            s.set_macro_targets(knob, &[gain_of(a, 0.4, 0.6, true)])?;
            s.commit()?;
            s.set_macro(knob, 1.0)?;
            follows(&render(&mut s, block, &mut at, 1.0, false)?, |x| 0.3 + 0.4 * x, down, &format!("{name}, beside a knob, blocks of {block}"));
        }

        // A lane reaching its own plugin is refused, through the control or through the graph.
        let (mut s, [seq, a, _], control) = sequenced(&sequencer, &fixture)?;
        assert!(s.set_macro_source(control, a, 0).is_err(), "a lane driving its own plugin's parameter");
        s.set_macro_source(control, seq, 0)?;
        s.commit()?;
        let params = s.parameters(seq)?;
        let (first, last) = (params.first().ok_or("no parameters")?.id, params.last().ok_or("no parameters")?.id);
        assert!(s.set_macro_targets(control, &[MacroTarget { node: seq, param: last, ..MacroTarget::default() }]).is_err(), "a target on the lane's own plugin");
        s.map_parameter(a, 0, seq, first)?;
        assert!(s.set_macro_source(control, seq, 1).is_err(), "a lane reaching its own plugin through the graph");
        s.unmap_parameter(a, 0);
        s.commit()?;

        // Saved and loaded with the Performance.
        let saved = home.path(&format!("lane-{name}"));
        s.save_performance(&saved)?;
        let mut t = two_outputs(BLOCK)?;
        t.load_performance(&saved, false)?;
        let source = t.macros().first().map(|m| (m.source_node, m.source_lane));
        assert_eq!(source, Some((node(&t, "seq")?, 0)), "the source is saved and loaded");
        t.set_playing(true);
        follows(&render(&mut t, BLOCK, &mut 0, 1.0, false)?, up, down, &format!("{name}, loaded"));

        // Undone, the lane drives nothing: the fixtures' default gain.
        assert!(s.undo()?);
        assert_eq!(s.macros().first().map(|m| m.source_node), Some(0), "undo takes the source away");
        s.set_playing(true);
        let take = render(&mut s, BLOCK, &mut 0, 0.2, false)?;
        assert!(near(take.first(0), 0.5) && near(take.first(1), 0.5), "undone: {} and {}", take.first(0), take.first(1));
    }
    Ok(())
}

/// A measured table curve (a converted controller box's) under a lane (#564): on the parameter, and on the way there through a
/// second control. Saved and loaded alike.
#[test]
fn a_table_curve_bends_a_lane() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-tables")?;
    let kinked: fn(f64) -> f64 = |x| 0.1 + 0.8 * if x < 0.5 { 0.4 * x } else { 0.2 + 1.6 * (x - 0.5) };
    let falling: fn(f64) -> f64 = |x| 0.2 + 0.4 * (1.0 - x);
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (mut s, [seq, a, b], control) = sequenced(&sequencer, &fixture)?;
        let second = s.add_macro("Second", 0)?;
        s.set_macro_targets(second, &[gain_of(b, 0.2, 0.6, false)])?;
        let bent = |target: MacroTarget, points: &[f64]| MacroTarget { curve: Curve::Table, points: points.to_vec(), ..target };
        let on = MacroTarget { kind: TargetKind::Macro, macro_id: second, end: 1.0, ..MacroTarget::default() };
        s.set_macro_targets(control, &[bent(gain_of(a, 0.1, 0.9, false), &[0.0, 0.2, 1.0]), bent(on, &[1.0, 0.0])])?;
        s.set_macro_source(control, seq, 0)?;
        s.commit()?;
        s.set_playing(true);
        follows(&render(&mut s, 37, &mut 0, 1.0, false)?, kinked, falling, &format!("{name}, table curves under a lane"));
        let saved = home.path(&format!("tables-{name}"));
        s.save_performance(&saved)?;
        let mut t = two_outputs(BLOCK)?;
        t.load_performance(&saved, false)?;
        t.set_playing(true);
        follows(&render(&mut t, BLOCK, &mut 0, 1.0, false)?, kinked, falling, &format!("{name}, table curves under a lane, loaded"));
    }
    Ok(())
}

/// The LFO's lane through a control to relative targets modulates each gain from each point to the next, every sample
/// checked; the gains keep their values. At 1,000 Hz its points are 3 samples apart, each reaching four targets, none lost.
#[test]
fn an_lfo_modulates_at_every_point() -> Res {
    let Some([lfo, fixture]) = fixtures(["OSCAIRN_TEST_LFO", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = begin("source-lfo")?;
    let (a, b) = swings();
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        for (shape, hz, count, apart) in [(SINE, 3.0, 2, 32), (TRIANGLE, 3.0, 2, 32), (SINE, 1000.0, 4, 3)] {
            assert_eq!(spacing(hz), apart);
            for block in [BLOCK, 37] {
                let what = format!("{name}, shape {shape} at {hz} Hz, blocks of {block}");
                let (mut s, l, nodes) = modulated(&lfo, &fixture, BLOCK, shape, hz, count, &a, &b)?;
                let take = render(&mut s, block, &mut 0, 0.5, true)?;
                let all = points(shape, hz, take.end());
                let mut most = 0.0f64;
                for (&(at, w), &(next, _)) in all.iter().zip(all.iter().skip(1)) {
                    let x = (0.5 + 0.5 * w).clamp(0.0, 1.0);
                    for sample in at..next {
                        for output in 0..count as usize {
                            let expected = if output % 2 == 0 { 0.3 + 0.4 * x } else { 0.7 - 0.4 * x };
                            assert!(near(take.at(output, sample), expected), "{what}: sample {sample} of output {output} is {}, not {expected}", take.at(output, sample));
                        }
                    }
                    most = most.max((take.at(0, at) - 0.5).abs());
                }
                assert!(all.len() > if hz < 100.0 { 700 } else { 7900 } && near(most, 0.2), "{what}: {} points, each gain swung 0.2 either way: {most}", all.len());
                assert_eq!(s.session_status().graph_event_drops, 0, "{what}: none dropped");
                for &node in &nodes {
                    assert!(near(s.parameter(node, GAIN)?, 0.5), "{what}: modulation leaves the gain's value");
                }
                assert!(s.macros().first().is_some_and(|m| near(m.value, 0.5)), "{what}: the control keeps its own value");
                let graph = ask(&mut oscairn_control::JsonRpc::new(), &mut s, "graph.get", "{}");
                assert!(l != 0 && graph.contains(r#""LFO""#), "{what}: the LFO's lane is listed by name");
            }
        }
    }
    Ok(())
}

/// The envelope follower's lane (plugins/envelope-follower) through a control moves B's gain with the loudness of A's sound, in
/// A's chain or at the end of a wire of its own, every sample checked against the sound played; and never A's own.
#[test]
fn a_follower_moves_one_sound_with_another() -> Res {
    let Some([follower, fixture]) = fixtures(["OSCAIRN_TEST_ENVELOPE_FOLLOWER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = begin("source-follower")?;
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        for (chain, block) in [(true, BLOCK), (true, 37), (false, BLOCK)] {
            let what = format!("{name}, in the chain: {chain}, blocks of {block}");
            let mut s = two_outputs(BLOCK)?;
            let (a, b, f) = (s.add("a", &fixture, "")?, s.add("b", &fixture, "")?, s.add("follower", &follower, "")?);
            for node in [a, b] {
                s.connect_notes(GRAPH_INPUT, node)?;
            }
            for channel in [0, 1] {
                let mut route = |from, to| s.connect_route(&Connection { from, to, channels: 1, gain: 1.0, live: [0; 4] });
                route((a, 0, 0), (f, 0, channel))?;
                route(if chain { (f, 0, channel) } else { (a, 0, 0) }, (GRAPH_OUTPUT, 0, channel))?;
            }
            wire(&mut s, b, 1, 0)?;
            let control = s.add_macro("Loudness", 0)?;
            s.set_macro_targets(control, &[gain_of(b, 0.2, 0.6, false)])?;
            s.set_macro_source(control, f, 0)?;
            assert!(s.set_macro_targets(control, &[gain_of(a, 0.2, 0.6, false)]).is_err(), "{what}: a follower moving the sound it follows");
            s.commit()?;
            let (mut at, mut level, mut value, mut least, mut most) = (0, 0.0f64, 0.0f64, 1.0f64, 0.0f64);
            for gain in [0.5, 0.01, 0.9] {
                s.set_parameter(a, GAIN, gain)?;
                let first = at == 0;
                let take = render(&mut s, block, &mut at, 0.3, first)?;
                for sample in take.start..take.end() {
                    if sample % 32 == 0 {
                        value = ((20.0 * level.log10() + 76.0) / 96.0).clamp(0.0, 1.0);
                    }
                    assert!(near(take.at(1, sample), 0.2 + 0.4 * value), "{what}: sample {sample} is {}, not {}", take.at(1, sample), 0.2 + 0.4 * value);
                    let now = take.at(0, sample).abs() + take.at(2, sample).abs();
                    let time = if now > level { 0.026 } else { 0.075 }; // its default Attack and Release
                    level = now + (level - now) * (-1.0 / (time * RATE)).exp();
                    (least, most) = (least.min(level), most.max(level));
                }
            }
            assert!(least < 0.1 && most > 0.5, "{what}: the sound moved, {least} to {most}");
            assert_eq!(s.session_status().graph_event_drops, 0, "{what}: none dropped");
        }
    }
    Ok(())
}

/// A square at 3 Hz has its two values only; at 1,000 Hz it is band-limited, with points between them at each step.
#[test]
fn a_fast_square_is_band_limited() -> Res {
    let Some([lfo, fixture]) = fixtures(["OSCAIRN_TEST_LFO", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = begin("source-square")?;
    place("", 0);
    let (a, b) = swings();
    for (hz, limited) in [(3.0, false), (1000.0, true)] {
        let (mut s, ..) = modulated(&lfo, &fixture, BLOCK, SQUARE, hz, 2, &a, &b)?;
        let take = render(&mut s, BLOCK, &mut 0, 0.1, true)?;
        let between = (0..take.end()).filter(|&i| !near(take.at(0, i), 0.3) && !near(take.at(0, i), 0.7)).count();
        assert!(if limited { between > 100 } else { between == 0 }, "at {hz} Hz, {between} samples between its two values");
    }
    Ok(())
}

/// Three controls on the LFO's lane at its top rate bring one gain 768 points a block, past the 512 a block holds: the newest
/// replace the last waiting, each counted, and its plugin is never reset (its held note sounds on).
#[test]
fn a_full_target_thins_the_points() -> Res {
    let Some([lfo, fixture]) = fixtures(["OSCAIRN_TEST_LFO", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = begin("source-thinned")?;
    place("", 0);
    let (a, b) = swings();
    let (mut s, l, nodes) = modulated(&lfo, &fixture, 512, SINE, 1357.0, 2, &a, &b)?;
    for _ in 0..2 {
        let more = s.add_macro("More", 0)?;
        s.set_macro_targets(more, &[gain_of(*nodes.first().ok_or("no node")?, 0.3, 0.7, true)])?;
        s.set_macro_source(more, l, 0)?;
    }
    s.commit()?;
    let take = render(&mut s, 512, &mut 0, 0.5, true)?;
    let (blocks, drops) = (take.end() as u64 / 512, s.session_status().graph_event_drops);
    assert!((0..take.end()).all(|i| take.at(0, i) != 0.0), "its note sounds throughout");
    assert!(drops > 0 && drops <= 256 * blocks, "the points thinned are counted: {drops} in {blocks} blocks");
    Ok(())
}

/// The Basic Synth's Brightness modulated: the sound moves, the parameter does not.
#[test]
fn a_synths_sound_moves_and_its_parameter_stays() -> Res {
    let Some([lfo, synth]) = fixtures(["OSCAIRN_TEST_LFO", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = begin("source-synth")?;
    place("", 0);
    let play = |driven: bool| -> Res<Vec<f32>> {
        let mut s = two_outputs(BLOCK)?;
        let (l, v) = (s.add("lfo", &lfo, "")?, s.add("synth", &synth, "")?);
        s.set_parameter(l, LFO_RATE, rate_position(5.0))?;
        s.set_parameter(v, 1, 0.5)?;
        s.connect_notes(GRAPH_INPUT, v)?;
        s.connect_audio(v, GRAPH_OUTPUT)?;
        let bright = s.add_macro("Bright", 0)?;
        s.set_macro_targets(bright, &[MacroTarget { node: v, param: 1, relative: true, ..MacroTarget::default() }])?;
        if driven {
            s.set_macro_source(bright, l, 0)?;
        }
        s.commit()?;
        s.set_macro(bright, 0.5)?;
        let take = render(&mut s, BLOCK, &mut 0, 0.5, true)?;
        assert!(near(s.parameter(v, 1)?, 0.5), "Brightness keeps its value");
        let [left, ..] = take.out;
        Ok(left)
    };
    let (still, moved) = (play(false)?, play(true)?);
    let difference: f32 = still.iter().zip(&moved).map(|(a, b)| (a - b).abs()).sum();
    let level: f32 = still.iter().map(|v| v.abs()).sum();
    assert!(level > 0.0 && difference > 0.05 * level, "the LFO on Brightness changes the sound: {difference} of {level}");
    Ok(())
}

/// Saved mid-swing: an absolute target loads where the control's own value puts it, a relative one at its value, as when
/// saved with the LFO removed. A Sound the same.
#[test]
fn a_save_holds_no_modulation() -> Res {
    let Some([lfo, sequencer, fixture]) = fixtures(["OSCAIRN_TEST_LFO", "OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-saved")?;
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (mut s, l, nodes) = modulated(&lfo, &fixture, BLOCK, TRIANGLE, 3.0, 2, &gain_of(0, 0.2, 0.6, false), &gain_of(0, 0.3, 0.7, true))?;
        let a = *nodes.first().ok_or("no node")?;
        render(&mut s, BLOCK, &mut 0, 0.1, true)?; // 0.3 of a cycle
        let driven = s.parameter(a, GAIN)?;
        assert!((driven - 0.4).abs() > 0.02, "{name}: mid-swing the absolute target is driven away from 0.4: {driven}");
        let (swing, still) = (home.path(&format!("swing-{name}")), home.path(&format!("still-{name}")));
        s.save_performance(&swing)?;
        s.remove(l, false)?;
        s.commit()?;
        assert!(near(s.parameter(a, GAIN)?, 0.4), "{name}: with the LFO gone it is where the control puts it");
        s.save_performance(&still)?;
        for saved in [&swing, &still] {
            let mut t = two_outputs(BLOCK)?;
            t.load_performance(saved, false)?;
            assert!(near(t.parameter(node(&t, "a")?, GAIN)?, 0.4) && near(t.parameter(node(&t, "b")?, GAIN)?, 0.5), "{saved}: loaded unmodulated");
            assert!(t.macros().first().is_some_and(|m| near(m.value, 0.5)), "{saved}: the control at its own value");
            if let Ok(l) = node(&t, "lfo") {
                assert!(near(t.parameter(l, LFO_RATE)?, rate_position(3.0)), "{saved}: the LFO's own parameters are saved");
            }
        }

        // A Sound, its control driven by its own sequencer's lane.
        let mut s = two_outputs(BLOCK)?;
        let (seq, a) = (s.add("seq", &sequencer, "")?, s.add("a", &fixture, "")?);
        let part = s.add_part("Locks", PartInput { kind: InputKind::None, ..PartInput::default() }, None)?;
        s.insert_into_part(part, 0, seq, ChainPlace::default())?;
        s.insert_into_part(part, 1, a, ChainPlace::default())?;
        s.commit()?;
        let control = s.add_macro("Lock", part)?;
        s.set_macro_targets(control, &[gain_of(a, 0.2, 0.6, false)])?;
        s.set_macro_source(control, seq, 0)?;
        s.commit()?;
        s.set_macro(control, 0.5)?;
        s.set_playing(true);
        render(&mut s, BLOCK, &mut 0, 0.2, false)?;
        s.set_playing(false);
        render(&mut s, BLOCK, &mut 0, 0.01, false)?;
        let driven = s.parameter(a, GAIN)?;
        assert!((driven - 0.4).abs() > 0.02, "{name}: the lane has the target away from 0.4 as the Sound is saved: {driven}");
        let saved = s.save_part_as_sound(part, &format!("Locks {name}"), false)?.id;
        s.load_sound(part, &saved)?;
        let new = s.part_from_sound(&saved)?;
        for into in [part, new] {
            let node = s.parts().iter().find(|p| p.id == into).and_then(|p| p.chain.get(1).copied()).ok_or("no instrument in the part")?;
            assert!(s.macros().iter().any(|m| m.part == into && near(m.value, 0.5) && m.source_node != 0), "{name}: its control at its own value, driven by its lane");
            assert!(near(s.parameter(node, GAIN)?, 0.4), "{name}: its target where the control puts it: {}", s.parameter(node, GAIN)?);
        }
    }
    Ok(())
}

/// Issue 916: an LFO in a part's chain, wherever it stands, lets the part's notes and sound by and moves the part's own effect at
/// every one of its points; the part's mod wheel, a controller box, sums on the same parameter. Saved and loaded with the
/// Performance, and as a Sound.
#[test]
fn an_lfo_and_a_controller_move_the_parts_effect() -> Res {
    let Some([lfo, fixture]) = fixtures(["OSCAIRN_TEST_LFO", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-part-effect")?;
    // The synth's 0.5 through the effect's gain: its base 0.5, the LFO's 0.2 either way, and the wheel's box.
    let swings = |take: &Take, from: usize, wheel: f64, what: &str| {
        let all = points(SINE, 3.0, take.end());
        let mut checked = 0;
        for (&(at, w), &(next, _)) in all.iter().zip(all.iter().skip(1)).filter(|((at, _), _)| *at >= from) {
            for sample in [at, next - 1] {
                let expected = 0.5 * (0.5 + 0.2 * w + wheel);
                assert!(near(take.at(0, sample), expected), "{what}: sample {sample} is {}, not {expected}", take.at(0, sample));
            }
            checked += 1;
        }
        assert!(checked > 300, "{what}: {checked} points");
    };
    let wheels = |s: &mut Rig| s.set_controllers(vec![ControlGroup { kind: "wheels".into(), count: 2, functions: vec!["pitchBend".into(), "modulation".into()], ..ControlGroup::default() }], Vec::new());
    let turn = |s: &mut Rig, value: f64| s.controller_control("wheel:2", ControlInput { kind: ControlInputKind::Absolute, value });
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        for position in 0..3u32 {
            let what = format!("{name}, the LFO at {position}");
            let mut s = two_outputs(BLOCK)?;
            wheels(&mut s)?;
            let (l, synth, fx) = (s.add("lfo", &lfo, "")?, s.add("synth", &fixture, "org.kick.test.synth")?, s.add("fx", &fixture, "org.kick.test.effect")?);
            for (param, value) in [(LFO_RATE, rate_position(3.0)), (LFO_SHAPE, f64::from(SINE)), (LFO_DEPTH, 0.5)] {
                s.set_parameter(l, param, value)?;
            }
            s.set_parameter(fx, GAIN, 0.5)?;
            let part = s.add_part("Keys", PartInput::default(), None)?;
            s.insert_into_part(part, 0, synth, ChainPlace::default())?;
            s.insert_into_part(part, 1, fx, ChainPlace::default())?;
            s.insert_into_part(part, position, l, ChainPlace::default())?;
            let (slot, control) = (s.add_macro("Part LFO 1", part)?, s.add_macro("Mod Wheel", part)?);
            s.set_macro(slot, 0.5)?;
            s.set_macro_targets(slot, &[gain_of(fx, 0.3, 0.7, true)])?;
            s.set_macro_source(slot, l, 0)?;
            s.set_macro_targets(control, &[gain_of(fx, 0.5, 0.7, true)])?;
            s.assign("wheel:2", Assignment { kind: AssignmentKind::Control, id: control, ..Assignment::default() }, part, false)?;
            s.commit()?;
            let saved = home.path(&format!("effect-{name}-{position}"));
            s.save_performance(&saved)?;
            let sound = s.save_part_as_sound(part, &format!("Effect {name} {position}"), false)?.id;

            let mut t = two_outputs(BLOCK)?;
            wheels(&mut t)?;
            t.load_performance(&saved, false)?;
            let mut u = two_outputs(BLOCK)?;
            wheels(&mut u)?;
            u.part_from_sound(&sound)?;
            u.commit()?;
            for (s, from) in [(&mut s, "played"), (&mut t, "loaded"), (&mut u, "as a Sound")] {
                let what = format!("{what}, {from}");
                let mut at = 0;
                swings(&render(s, BLOCK, &mut at, 0.3, true)?, 0, 0.0, &what);
                turn(s, 0.0); // picked up where the control is
                turn(s, 1.0);
                let take = render(s, BLOCK, &mut at, 0.3, false)?;
                swings(&take, take.start + 2 * BLOCK, 0.2, &format!("{what}, the wheel up"));
                // The wheel's box edited mid-swing: the base is what it was.
                let control = s.macros().iter().find(|m| m.name == "Mod Wheel").cloned().ok_or("no wheel control")?;
                s.set_macro_targets(control.id, &control.targets)?;
                s.commit()?;
                let take = render(s, BLOCK, &mut at, 0.3, false)?;
                swings(&take, take.start + 2 * BLOCK, 0.2, &format!("{what}, its box edited"));
                assert_eq!(s.session_status().graph_event_drops, 0, "{what}: none dropped");
            }

            // Switched off, it still lets the part by.
            s.set_node_enabled(l, false)?;
            s.commit()?;
            let take = render(&mut s, BLOCK, &mut 0, 0.1, false)?;
            assert!((take.start..take.end()).all(|i| take.at(0, i) > 0.1), "{what}: off, the part plays on");
        }
    }
    Ok(())
}

/// Issue 916: a part's MIDI output plays what its instruments play: an LFO that hears the part's keys (to restart at each) before a
/// note effect sends no second copy of them.
#[test]
fn an_lfo_in_a_part_sends_no_midi() -> Res {
    let Some([lfo, transpose, fixture]) = fixtures(["OSCAIRN_TEST_LFO", "OSCAIRN_TEST_TRANSPOSE", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = begin("source-midi-out")?;
    place("", 0);
    let mut s = two_outputs(BLOCK)?;
    s.set_midi_outputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 3, name: "TR-8S".into(), port: 0 }]);
    let part = s.add_part("Keys", PartInput::default(), None)?;
    let (l, up, synth) = (s.add("lfo", &lfo, "")?, s.add("up", &transpose, "")?, s.add("synth", &fixture, "org.kick.test.synth")?);
    let semitones = s.parameters(up)?.first().map(|p| p.id).ok_or("no parameter")?;
    s.set_parameter(up, semitones, 12.0)?;
    for (index, node) in (0..).zip([l, up, synth]) {
        s.insert_into_part(part, index, node, ChainPlace::default())?;
    }
    s.set_part_midi_out(part, PartMidiOut { devices: vec![DeviceRule::default()], channel: 0 })?;
    s.commit()?;
    let mut out = [(); 4].map(|()| vec![0f32; BLOCK]);
    let [l, r, bl, br] = &mut out;
    s.service()?;
    assert!(s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr(), bl.as_mut_ptr(), br.as_mut_ptr()], BLOCK as u32, &[Event::midi(0x90, 60, 100, 0)], &[], &[]));
    let keys: Vec<u8> = s.audio.midi_output().iter().filter(|m| m.bytes.first().is_some_and(|b| b & 0xf0 == 0x90)).filter_map(|m| m.bytes.get(1).copied()).collect();
    assert_eq!(keys, [72], "the key once, as the instrument plays it");
    Ok(())
}

/// Issue 916: what a plugin with only lanes lets by counts in the bound on a part's split paths, so a hostile chain is refused as
/// it is without it.
#[test]
fn an_lfo_between_splits_does_not_hide_their_paths() -> Res {
    let Some([lfo]) = fixtures(["OSCAIRN_TEST_LFO"]) else { return Ok(()) };
    let _home = begin("source-splits")?;
    place("", 0);
    let most = |with: bool| -> Res<u32> {
        let mut s = two_outputs(BLOCK)?;
        let part = s.add_part("Keys", PartInput::default(), None)?;
        for n in 0..64 {
            let end = s.parts().first().map_or(0, |p| p.chain.len() as u32);
            if s.add_split(part, end, ChainPlace::default(), SplitKind::Copy, 0, 0).is_err() {
                return Ok(n);
            }
            if with && n < 4 {
                let l = s.add(&format!("lfo {n}"), &lfo, "")?;
                s.insert_into_part(part, end + 1, l, ChainPlace::default())?;
            }
        }
        Err("never refused".into())
    };
    let (without, with) = (most(false)?, most(true)?);
    assert!(with <= without, "{with} splits with LFOs between them, {without} without");
    Ok(())
}

fn delivery(s: &Rig, control: u32) -> String {
    s.macros().iter().find(|m| m.id == control).and_then(|m| m.targets.first()).map(|t| format!("{:?}", t.delivery)).unwrap_or_default()
}
/// RFC 0011: every relative target on a parameter that takes CLAP modulation is modulation, however its control is driven: by
/// a knob, through a second control, by a lane through both. Its value and saved state stay, and moving the knob is no edit.
#[test]
fn a_knob_modulates_too() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-knob")?;
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut s = two_outputs(BLOCK)?;
        let (a, b, plain) = (s.add("a", &fixture, "")?, s.add("b", &fixture, "")?, s.add("fx", &fixture, "org.kick.test.effect")?);
        for (port, node) in [(0, a), (1, b)] {
            s.connect_notes(GRAPH_INPUT, node)?;
            wire(&mut s, node, port, 0)?;
        }
        let knob = s.add_macro("Knob", 0)?;
        s.set_macro_targets(knob, &[gain_of(a, 0.3, 0.7, true)])?;
        s.set_macro(knob, 0.5)?;
        s.commit()?;
        assert_eq!(delivery(&s, knob), "Modulation", "{name}");
        let state = |s: &mut Rig, file: &str| -> Res<Vec<u8>> {
            let folder = home.path(&format!("{file}-{name}"));
            s.save_state(a, &folder).map_err(|e| e.message)?;
            std::fs::read(Path::new(&folder).join("state.clap")).map_err(|e| e.to_string())
        };
        let rest = state(&mut s, "rest")?;
        let undo = s.history().0;
        s.set_macro(knob, 1.0)?;
        let mut at = 0;
        let take = render(&mut s, BLOCK, &mut at, 0.02, true)?;
        assert!(near(take.first(0), 0.7) && near(take.at(0, take.end() - 1), 0.7), "{name}: the knob at its top modulates A's 0.5 by 0.2: {}", take.first(0));
        assert!(near(s.parameter(a, GAIN)?, 0.5) && s.history().0 == undo, "{name}: its value stays, and moving the knob is no edit");
        assert_eq!(state(&mut s, "up")?, rest, "{name}: A's state is the same with the knob at rest and at its top");
        let saved = home.path(&format!("knob-{name}"));
        s.save_performance(&saved)?;
        let mut t = two_outputs(BLOCK)?;
        t.load_performance(&saved, false)?;
        let take = render(&mut t, BLOCK, &mut 0, 0.02, true)?;
        assert!(near(t.parameter(node(&t, "a")?, GAIN)?, 0.5) && near(take.first(0), 0.7), "{name}: loaded, the saved knob modulates it again: {}", take.first(0));
        s.set_macro(knob, 0.5)?;
        assert!(near(render(&mut s, BLOCK, &mut at, 0.02, false)?.first(0), 0.5), "{name}: back at the middle, none");
        s.set_macro(knob, 0.0)?;
        s.set_macro_targets(knob, &[])?;
        assert!(near(render(&mut s, BLOCK, &mut at, 0.02, false)?.first(0), 0.5), "{name}: a target taken away takes its modulation with it");

        // Super drives Assign, whose relative target modulates B: by a knob, then by the sequencer's lane.
        let (assign, over) = (s.add_macro("Assign", 0)?, s.add_macro("Super", 0)?);
        s.set_macro_targets(assign, &[gain_of(b, 0.3, 0.7, true)])?;
        s.set_macro_targets(over, &[MacroTarget { kind: TargetKind::Macro, macro_id: assign, ..MacroTarget::default() }])?;
        s.commit()?;
        s.set_macro(over, 0.0)?;
        let take = render(&mut s, BLOCK, &mut at, 0.02, false)?;
        assert!(near(take.first(1), 0.3) && near(s.parameter(b, GAIN)?, 0.5), "{name}: Super at 0 modulates B by -0.2: {}", take.first(1));
        let seq = s.add("seq", &sequencer, "")?;
        s.connect_notes(seq, b)?;
        s.set_macro_source(over, seq, 0)?;
        s.commit()?;
        assert_eq!(delivery(&s, assign), "LaneModulation", "{name}");
        s.set_playing(true);
        let take = render(&mut s, BLOCK, &mut 0, 0.7, false)?;
        let heard: Vec<_> = steps(&take).map(|(at, lock)| (take.at(1, at), 0.3 + 0.4 * lock)).collect();
        assert!(heard.len() >= 5 && heard.iter().all(|&(got, expected)| near(got, expected)), "{name}: the lane through two controls: {heard:?}");
        assert!(near(s.parameter(b, GAIN)?, 0.5), "{name}: the lane leaves B's value");
        s.set_playing(false);

        // A parameter that takes no modulation gets the sum as its value.
        let sum = s.add_macro("Plain", 0)?;
        s.set_macro_targets(sum, &[gain_of(plain, 0.3, 0.7, true)])?;
        s.commit()?;
        assert_eq!(delivery(&s, sum), "Value", "{name}");
        s.set_macro(sum, 1.0)?;
        s.service()?;
        assert!(near(s.parameter(plain, GAIN)?, 0.7), "{name}: {}", s.parameter(plain, GAIN)?);
    }
    Ok(())
}

/// What an output plays of the held key at a lock.
type Heard = fn(f64) -> f64;
/// Three milliseconds: what a lane's point ramps a fader over.
const RAMP: usize = 144;
/// A key held in a part at 0.5, to Main and through its send to a bus on B, the sequencer (in no part) and the control its
/// lane drives, whose one target is the part's `kind` between `start` and `end`: (Session, the part, the control).
fn faded(sequencer: &str, fixture: &str, kind: TargetKind, start: f64, end: f64, send: f64) -> Res<(Rig, u32, u32)> {
    let mut s = two_outputs(BLOCK)?;
    let (seq, a) = (s.add("seq", sequencer, "")?, s.add("a", fixture, "")?);
    let part = s.add_part("Keys", PartInput::default(), None)?;
    let bus = s.add_part("Bus", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
    s.insert_into_part(part, 0, a, ChainPlace::default())?;
    s.set_part_output(bus, 0, Some(1))?;
    s.set_send(part, bus, Some(send))?;
    s.commit()?;
    let control = s.add_macro("Lock", 0)?;
    s.set_macro_targets(control, &[MacroTarget { kind, part, bus: if kind == TargetKind::SendLevel { bus } else { 0 }, start, end, ..MacroTarget::default() }])?;
    s.set_macro_source(control, seq, 0)?;
    s.commit()?;
    Ok((s, part, control))
}
/// Every sample from the first step's ramp on: each step's gain ramped to from its first sample over RAMP, then held.
fn fades(take: &Take, output: usize, gain: impl Fn(f64) -> f64, what: &str) {
    let mut last = None;
    let mut checked = 0;
    for (at, lock) in steps(take) {
        let to = 0.5 * gain(lock);
        for i in if last.is_none() { RAMP } else { 0 }..STEP.min(take.end() - at) {
            let expected = last.map_or(to, |from| from + (to - from) * ((i + 1) as f64 / RAMP as f64).min(1.0));
            let got = take.at(output, at + i);
            assert!((got - expected).abs() < 1e-5, "{what}: {i} samples into the step at {at}, output {output} is {got}, not {expected}");
        }
        last = Some(to);
        checked += 1;
    }
    assert!(checked >= 5, "{what}: {checked} steps");
}
/// Issue 812: a lane's control moves a part's level (its post-fader send with it), its mute and its send, each from the
/// lane's own sample over the same short ramp whatever the block; a send at 0 too. The part's own values stay.
#[test]
fn a_lane_moves_a_parts_level_mute_and_send() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-faders")?;
    let level: Heard = |x| 0.2 + 0.4 * x;
    let open: Heard = |x| if x >= 0.5 { 0.0 } else { 1.0 };
    let cases: [(TargetKind, f64, f64, f64, Heard, Heard); 3] = [
        (TargetKind::PartLevel, 0.2, 0.6, 0.5, level, |x| 0.5 * (0.2 + 0.4 * x)),
        (TargetKind::PartMute, 0.0, 1.0, 1.0, open, open),
        (TargetKind::SendLevel, 0.0, 1.0, 0.0, |_| 1.0, |x| x),
    ];
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        for (kind, start, end, send, main, bus) in cases {
            for block in [BLOCK, 37] {
                let what = format!("{name}, {kind:?}, blocks of {block}");
                let (mut s, part, _) = faded(&sequencer, &fixture, kind, start, end, send)?;
                s.set_playing(true);
                let take = render(&mut s, block, &mut 0, 1.0, true)?;
                fades(&take, 0, main, &what);
                fades(&take, 1, bus, &what);
                let p = s.parts().iter().find(|p| p.id == part).cloned().ok_or("no part")?;
                assert!(!p.mute && near(p.level, 1.0), "{what}: the part's own values");
                assert_eq!(s.session_status().graph_event_drops, 0, "{what}");
                if kind == TargetKind::PartLevel && block == BLOCK {
                    let peak = s.part_meters().iter().find(|m| m.part == part).map_or(0.0, |m| m.peak);
                    assert!(peak > 0.1 && peak < 0.3, "{what}: its meter shows what the lane lets through: {peak}");
                }
                if block == BLOCK {
                    let room = bus_of(&s)?;
                    metered(&mut s, &[(part, 0), (room, 1)], &what)?;
                }
            }
        }

        // The fader's own move holds until the lane's next point; what the lane drives loads with the Performance; and once
        // the lane drives nothing, the fader is where the part has it.
        let (mut s, part, control) = faded(&sequencer, &fixture, TargetKind::PartLevel, 0.2, 0.6, 0.5)?;
        let saved = home.path(&format!("faders-{name}"));
        s.save_performance(&saved)?;
        let mut t = two_outputs(BLOCK)?;
        t.load_performance(&saved, false)?;
        t.set_playing(true);
        fades(&render(&mut t, BLOCK, &mut 0, 1.0, true)?, 0, level, &format!("{name}, loaded"));

        s.set_playing(true);
        let mut at = 0;
        render(&mut s, BLOCK, &mut at, 0.02, true)?;
        s.set_part_level(part, 0.9, false)?;
        s.commit()?;
        let take = render(&mut s, BLOCK, &mut at, 0.2, false)?;
        assert!(near(take.at(0, take.start + BLOCK), 0.45), "{name}: the fader moved by hand: {}", take.at(0, take.start + BLOCK));
        assert!(near(take.at(0, STEP + RAMP), 0.5 * level(LOCKS[1])), "{name}: the lane's next point: {}", take.at(0, STEP + RAMP));
        s.set_macro_source(control, 0, 0)?;
        s.commit()?;
        let take = render(&mut s, BLOCK, &mut at, 0.05, false)?;
        let own = s.parts().iter().find(|p| p.id == part).map(|p| p.level).ok_or("no part")?;
        assert!(near(take.at(0, take.end() - 1), 0.5 * own), "{name}: the lane gone, the part's own level {own}: {}", take.at(0, take.end() - 1));
        let click = take.out[0].iter().zip(take.out[0].iter().skip(1)).map(|(a, b)| (b - a).abs()).fold(0.0, f32::max);
        assert!(click < 0.01, "{name}: back without a click: {click}");
    }
    Ok(())
}
fn bus_of(s: &Rig) -> Res<u32> {
    s.parts().iter().find(|p| p.input.kind == InputKind::Bus).map(|p| p.id).ok_or_else(|| "no bus".into())
}
/// The transport stopped where the lane left its faders, and the meters' hold run out: each part's meter is what its output plays.
fn metered(s: &mut Rig, parts: &[(u32, usize)], what: &str) -> Res {
    s.set_playing(false);
    let take = render(s, BLOCK, &mut 0, 5.0, false)?;
    s.service()?;
    for &(part, output) in parts {
        let peak = s.part_meters().iter().find(|m| m.part == part).map_or(-1.0, |m| m.peak);
        let heard = take.at(output, take.end() - 1);
        assert!((peak - heard).abs() < 1e-4, "{what}: output {output} plays {heard}, the meter of {part} shows {peak}");
    }
    Ok(())
}

/// Issue 828: the meters of the empty buses a part's sound passes follow a lane too, each at its own fader.
#[test]
fn an_empty_buss_meter_follows_the_lane() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = begin("source-bus-meters")?;
    place("", 0);
    let mut s = two_outputs(BLOCK)?;
    let (seq, a) = (s.add("seq", &sequencer, "")?, s.add("a", &fixture, "")?);
    let part = s.add_part("Keys", PartInput::default(), None)?;
    let bus = || PartInput { kind: InputKind::Bus, ..PartInput::default() };
    let (first, second) = (s.add_part("First", bus(), None)?, s.add_part("Second", bus(), None)?);
    s.insert_into_part(part, 0, a, ChainPlace::default())?;
    s.set_part_output(part, first, None)?;
    s.set_part_output(first, second, None)?;
    s.set_part_level(second, 0.5, false)?;
    let control = s.add_macro("Lock", 0)?;
    s.set_macro_targets(control, &[MacroTarget { kind: TargetKind::PartLevel, part: first, start: 0.2, end: 0.6, ..MacroTarget::default() }])?;
    s.set_macro_source(control, seq, 0)?;
    s.commit()?;
    s.set_playing(true);
    render(&mut s, BLOCK, &mut 0, 1.0, true)?;
    metered(&mut s, &[(second, 0)], "through two buses")?;
    let peak = |part| s.part_meters().iter().find(|m| m.part == part).map_or(-1.0, |m| m.peak);
    assert!((peak(part) - 0.5).abs() < 1e-4, "before the lane's fader: {}", peak(part));
    assert!((peak(first) - 2.0 * peak(second)).abs() < 1e-4 && peak(first) < 0.31, "{} then {}", peak(first), peak(second));
    Ok(())
}

/// What changes between a morph's two scenes, of the part, its bus, its plugin and a knob modulating that.
type Change = fn(&mut Rig, u32, u32, u32) -> Res;
/// `faded`'s part under a lane whose control morphs from a scene of it as it is to one with `change` made.
fn morphing(sequencer: &str, fixture: &str, send: f64, curve: SceneCurve, change: Change) -> Res<(Rig, u32, [u32; 2])> {
    let (mut s, part, control) = faded(sequencer, fixture, TargetKind::PartLevel, 0.0, 1.0, send)?;
    let (bus, a) = (bus_of(&s)?, node(&s, "a")?);
    s.set_macro_targets(control, &[])?;
    let knob = s.add_macro("Knob", 0)?;
    s.set_macro_targets(knob, &[gain_of(a, 0.3, 0.7, true)])?;
    s.set_macro(knob, 0.5)?;
    s.commit()?;
    let from = s.add_scene("From")?;
    change(&mut s, part, bus, knob)?;
    s.commit()?;
    let to = s.add_scene("To")?;
    s.set_scene_transition(to, 0, curve, Launch::Now)?;
    s.select_scene(from)?;
    s.set_macro_targets(control, &[MacroTarget { kind: TargetKind::Morph, scene_from: from, scene_to: to, ..MacroTarget::default() }])?;
    s.commit()?;
    Ok((s, part, [from, to]))
}
/// Every step from its first sample to its last: a parameter is there at once.
fn jumps(take: &Take, gain: Heard, what: &str) {
    let mut checked = 0;
    for (at, lock) in steps(take) {
        for i in [0, STEP - 1].into_iter().filter(|i| at + i < take.end()) {
            assert!((take.at(0, at + i) - gain(lock)).abs() < 1e-5, "{what}: {i} samples into the step at {at}: {}, not {}", take.at(0, at + i), gain(lock));
        }
        checked += 1;
    }
    assert!(checked >= 5, "{what}: {checked} steps");
}
/// Issue 828: a lane's control morphs between two scenes from the lane's own sample: the levels, mutes, sends, pans and the
/// master as live gains, by the second scene's curve; the plugins' parameters and what its controls move at once.
#[test]
fn a_lane_morphs_between_two_scenes() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-morphs")?;
    use SceneCurve::{Ease, EqualPower, Linear};
    let level: Change = |s, part, _, _| s.set_part_level(part, 0.4, false);
    let ease = |x: f64| x * x * (3.0 - 2.0 * x);
    let gains: [(&str, f64, SceneCurve, Change, Heard, Heard); 7] = [
        ("level", 0.5, Linear, level, |x| 1.0 - 0.6 * x, |x| 0.5 * (1.0 - 0.6 * x)),
        ("level, eased", 0.5, Ease, level, |x| 1.0 - 0.6 * (x * x * (3.0 - 2.0 * x)), |x| 0.5 * (1.0 - 0.6 * (x * x * (3.0 - 2.0 * x)))),
        ("level, equal power", 0.5, EqualPower, level, |x| (1.0 - x + 0.16 * x).sqrt(), |x| 0.5 * (1.0 - x + 0.16 * x).sqrt()),
        ("mute", 1.0, Linear, |s, part, _, _| s.set_part_level(part, 0.4, true), |x| 1.0 - x, |x| 1.0 - x),
        ("send", 0.0, Linear, |s, part, bus, _| s.set_send(part, bus, Some(1.0)), |_| 1.0, |x| x),
        ("pan", 1.0, Linear, |s, part, _, _| s.set_part_pan(part, 1.0), |x| 1.0 - x, |_| 1.0),
        ("master", 1.0, Linear, |s, _, _, _| s.set_master(0.5, 0.5), |x| (1.0 - 0.5 * x) * (1.0 - 0.5 * x), |_| 1.0),
    ];
    let values: [(&str, SceneCurve, Change, Heard); 2] = [
        ("parameter", Ease, |s, _, _, _| node(s, "a").and_then(|a| s.set_parameter(a, GAIN, 0.9)).map(|_| ()), |x| 0.5 + 0.4 * (x * x * (3.0 - 2.0 * x))),
        ("another control", Linear, |s, _, _, knob| s.set_macro(knob, 1.0), |x| 0.5 + 0.2 * x),
    ];
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        for (kind, send, curve, change, main, bus) in gains {
            for block in [BLOCK, 37] {
                let what = format!("{name}, {kind}, blocks of {block}");
                let (mut s, part, _) = morphing(&sequencer, &fixture, send, curve, change)?;
                s.set_playing(true);
                let take = render(&mut s, block, &mut 0, 1.0, true)?;
                fades(&take, 0, main, &what);
                fades(&take, 1, bus, &what);
                let p = s.parts().iter().find(|p| p.id == part).cloned().ok_or("no part")?;
                assert!(!p.mute && near(p.level, 1.0) && near(p.pan, 0.0), "{what}: the part's own values");
                assert_eq!(s.session_status().graph_event_drops, 0, "{what}");
                if block == BLOCK && kind != "master" {
                    let room = bus_of(&s)?;
                    metered(&mut s, &[(room, 1)], &what)?;
                }
            }
        }
        for (kind, curve, change, main) in values {
            let what = format!("{name}, {kind}");
            let (mut s, ..) = morphing(&sequencer, &fixture, 0.5, curve, change)?;
            s.set_playing(true);
            jumps(&render(&mut s, 37, &mut 0, 1.0, true)?, main, &what);
        }
    }

    // It loads with the Performance, and a scene edited is what the lane morphs to from then on, with no commit of the caller's.
    place("", 0);
    let (mut s, part, [_, to]) = morphing(&sequencer, &fixture, 0.5, Linear, level)?;
    let saved = home.path("morphs");
    s.save_performance(&saved)?;
    let mut t = two_outputs(BLOCK)?;
    t.load_performance(&saved, false)?;
    t.set_playing(true);
    fades(&render(&mut t, BLOCK, &mut 0, 1.0, true)?, 0, |x| 1.0 - 0.6 * x, "loaded");
    s.set_playing(true);
    let mut at = 0;
    let mut played =
        |s: &mut Rig, gain: &dyn Fn(f64) -> f64, what: &str| render(s, BLOCK, &mut at, 1.0, what == "its curve").map(|take| fades(&take, 0, gain, what));
    s.set_scene_transition(to, 0, Ease, Launch::Now)?;
    played(&mut s, &|x| 1.0 - 0.6 * ease(x), "its curve")?;
    s.set_part_level(part, 0.2, false)?;
    s.commit()?;
    s.store_scene(to)?;
    played(&mut s, &|x| 1.0 - 0.8 * ease(x), "stored again")?;
    s.remove_scene(to)?;
    played(&mut s, &|_| 0.2, "removed")?;
    Ok(())
}
/// Issue 828: what a morph would move of a plugin the lane's own plugin hears stays with the knobs, the assignment is not refused, and
/// the scenes' knob goes on modulating that plugin itself.
#[test]
fn a_morph_never_loops_to_the_lanes_plugin() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = begin("source-morph-loops")?;
    place("", 0);
    let change: Change = |s, _, _, knob| {
        let a = node(s, "a")?;
        s.set_parameter(a, GAIN, 0.7)?;
        s.set_macro(knob, 1.0)
    };
    let (mut s, ..) = morphing(&sequencer, &fixture, 0.5, SceneCurve::Linear, change)?;
    let (seq, a) = (node(&s, "seq")?, node(&s, "a")?);
    let [lock, knob] = s.macros().iter().map(|m| m.id).collect::<Vec<_>>()[..] else { return Err("two controls".into()) };
    assert_eq!(delivery(&s, knob), "LaneModulation");
    let param = s.parameters(seq)?.first().map(|p| p.id).ok_or("no parameter")?;
    s.map_parameter(a, 0, seq, param)?; // the sequencer now follows the synth
    s.commit()?;
    assert_eq!(delivery(&s, knob), "Modulation");
    s.set_macro(knob, 1.0)?;
    s.set_playing(true);
    let mut at = 0;
    jumps(&render(&mut s, BLOCK, &mut at, 1.0, true)?, |_| 0.7, "the knob's 0.2 on 0.5, and no lane");
    s.set_macro(lock, 1.0)?;
    let take = render(&mut s, BLOCK, &mut at, 0.1, false)?;
    assert!(near(take.at(0, take.end() - 1), 0.9), "the morph by its knob: {}", take.at(0, take.end() - 1));
    Ok(())
}
/// A recording of the part, taken after its fader, holds the fades the lane made: the same samples as the output's, where
/// it alone plays.
#[test]
fn a_recorded_part_has_the_lanes_fades() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-record")?;
    place("", 0);
    let (mut s, part, _) = faded(&sequencer, &fixture, TargetKind::PartLevel, 0.2, 0.6, 0.5)?;
    s.set_playing(true);
    let mut at = 0;
    render(&mut s, BLOCK, &mut at, 0.1, true)?;
    let taps = [RecordTap::default(), RecordTap { kind: TapKind::Part, part, ..RecordTap::default() }];
    let take = s.record_start(&taps, "Lane", RecordWhen::default()).map_err(|e| format!("{e:?}"))?;
    for _ in 0..10 {
        render(&mut s, BLOCK, &mut at, 0.05, false)?;
        std::thread::sleep(std::time::Duration::from_millis(20)); // the writer keeps up
    }
    s.record_stop(take).map_err(|e| format!("{e:?}"))?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while s.record_takes().iter().any(|t| t.state != "done") {
        assert!(std::time::Instant::now() < end, "the take is written: {:?}", s.record_takes().iter().map(|t| t.state.clone()).collect::<Vec<_>>());
        render(&mut s, BLOCK, &mut at, 0.01, false)?;
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut files = Vec::new();
    for folder in std::fs::read_dir(home.0.join("home/recordings")).map_err(|e| e.to_string())?.flatten() {
        for file in std::fs::read_dir(folder.path()).map_err(|e| e.to_string())?.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "wav")) {
            files.push((file.file_name(), std::fs::read(file.path()).map_err(|e| e.to_string())?));
        }
    }
    let [(_, a), (_, b)] = files.as_slice() else { return Err(format!("two files: {:?}", files.iter().map(|f| &f.0).collect::<Vec<_>>())) };
    assert!(a.len() > 100_000 && a.iter().any(|v| *v != 0) && a == b, "{} and {} bytes, first apart at {:?}", a.len(), b.len(), a.iter().zip(b).position(|(x, y)| x != y));
    Ok(())
}

/// A synth through a level follower to Main, whose lane drives a control over the synth's own gain.
fn followed(level: &str, fixture: &str, frames: usize) -> Res<(Rig, [u32; 2], u32)> {
    let mut s = two_outputs(frames)?;
    let (a, l) = (s.add("a", fixture, "")?, s.add("level", level, "")?);
    s.connect_notes(GRAPH_INPUT, a)?;
    s.connect_route(&Connection { from: (a, 0, 0), to: (l, 0, 0), channels: 1, gain: 1.0, live: [0; 4] })?;
    wire(&mut s, l, 0, 0)?;
    let control = s.add_macro("Follow", 0)?;
    s.set_macro_targets(control, &[gain_of(a, 0.1, 0.7, false)])?;
    s.commit()?;
    Ok((s, [a, l], control))
}
/// Issue 890: a lane moves the plugin whose sound it follows, 512 samples late, whatever the blocks and wherever the plugins
/// run, through a change of plan too: from its 0.5 the gain becomes 0.1 and 0.6 of what it was at the follower's point 512
/// samples before. Nothing is allocated, and a longer block, or a loop of sound, is refused.
#[test]
fn a_follower_moves_the_synth_it_follows() -> Res {
    const LATE: usize = 512;
    let Some([level, fixture]) = fixtures(["OSCAIRN_TEST_LEVEL", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("source-follower")?;
    let follows = |take: &Take, from: f64, what: &str| {
        let mut expected = vec![from; LATE];
        for i in LATE..take.end() {
            let point = expected.get((i - LATE) / 32 * 32).copied().unwrap_or(f64::NAN);
            expected.push(0.1 + 0.6 * point);
        }
        for (i, &e) in expected.iter().enumerate().skip(take.start) {
            assert!(near(take.at(0, i), e), "{what}: sample {i} is {}, not {e}", take.at(0, i));
        }
    };
    let down = [Event::midi(0x90, 60, 100, 0)];
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        for block in [512, 256, 100, 37] {
            let (mut s, [_, l], control) = followed(&level, &fixture, 512)?;
            s.set_macro_source(control, l, 0)?;
            s.commit()?;
            let mut take = Take { start: 0, out: Default::default() };
            for i in 0..8 * LATE / block {
                if i % 5 == 3 {
                    s.commit()?; // a plan in place of the last, points on their way
                }
                s.service()?;
                let mut out = [(); 4].map(|()| vec![0f32; block]);
                let outs = out.each_mut().map(|o| o.as_mut_ptr());
                assert!(forbid_allocation(|| s.audio.process_with(&[], &outs, block as u32, if i == 0 { &down } else { &[] }, &[], &[])));
                take.out.iter_mut().zip([0, 2, 1, 3]).for_each(|(whole, o)| whole.extend(out.get(o).into_iter().flatten()));
            }
            follows(&take, 0.5, &format!("{name}, blocks of {block}"));
            assert_eq!(s.session_status().graph_event_drops, 0);
        }
    }
    place("", 0);

    // Saved and loaded. The lane taken away, no point on its way arrives any more.
    let (mut s, [a, l], control) = followed(&level, &fixture, 512)?;
    s.set_macro_source(control, l, 0)?;
    s.commit()?;
    let saved = home.path("follower");
    s.save_performance(&saved)?;
    let mut t = two_outputs(512)?;
    t.load_performance(&saved, false)?;
    follows(&render(&mut t, 128, &mut 0, 0.1, true)?, 0.1, "loaded, the control at 0");
    render(&mut s, 128, &mut 0, 0.1, true)?;
    s.set_macro_source(control, 0, 0)?;
    s.set_parameter(a, GAIN, 0.9)?;
    s.commit()?;
    let take = render(&mut s, 128, &mut 0, 0.1, false)?;
    assert!((128..take.end()).all(|i| near(take.at(0, i), 0.9)), "the gain set stays");

    // Sound fed back is refused as ever, and so is the lane where a block may be longer than the delay.
    let back = Connection { from: (l, 0, 0), to: (l, 0, 0), channels: 2, gain: 1.0, live: [0; 4] };
    assert!(s.connect_route(&back).and_then(|()| s.commit()).is_err());
    let (mut long, [_, l], control) = followed(&level, &fixture, 1024)?;
    assert!(long.set_macro_source(control, l, 0).is_err());
    Ok(())
}
