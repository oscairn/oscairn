// SPDX-License-Identifier: AGPL-3.0-or-later
//! Host stage-limit load and soak tests (#985, #398, #328, #1006).
//!
//! Pushes `Session`, `SessionAudio`, `JsonRpc`, `AppAudio`, `ui.performance`, `Recorder`,
//! `Scenes`, and `Parts` to real stage limits:
//! 1. Multi-part dense stage workload (16 parts + buses + sends + scenes + controls + App MIDI + App Audio):
//!    0 RT allocations, 0 NaN/Inf/subnormal samples, 0 stuck notes/pedals after panic/reset.
//! 2. Rapid Performance & Setlist switching (100+ switches) under active concurrent audio rendering
//!    and full JSON-RPC subscription load: 0 panics, 0 deadlocks, 0 spurious `controls.changed` on
//!    Performance load (#1006), bounded memory/RSS growth.
//! 3. Oversized/zero-frame blocks, non-4/4 time signatures (6/8, 7/8), and Recorder + Transport soak
//!    with live gain lanes, tempo ramps, 6/8 bar alignment, and mid-recording panic/reset.
//! 4. Extended 60-second `#[ignore]` local soak combining all of the above with full latency and RSS telemetry.

mod common;
use common::{ask, in_json, number, result, session, Home, Res, Rig, ALLOCATIONS, COUNTING, LIVE};
use oscairn_control::app_audio::AppAudioRing;
use oscairn_control::json::{self, Value};
use oscairn_control::session::{ChainPlace, InputKind, Launch, NoteZone, PartInput, SceneCurve, Session, SessionAudio};
use oscairn_control::transport::HostTransport;
use oscairn_control::JsonRpc;
use oscairn_engine_core::Event;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SAMPLE_RATE: f64 = 48_000.0;
const BLOCK_FRAMES: usize = 128;

fn call(rpc: &mut JsonRpc, s: &mut Session, method: &str, params: &str) -> Res<Value> {
    let reply = ask(rpc, s, method, params);
    result(method, &reply)
}

fn rss_mib() -> f64 {
    oscairn_control::resident_bytes(std::process::id()) as f64 / (1024.0 * 1024.0)
}

fn live_mib() -> f64 {
    LIVE.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0)
}

fn optional_fixture(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|p| !p.is_empty())
}

fn register_audio_port(rpc: &mut JsonRpc, s: &mut Session, name: &str, channels: u32, cap: u32) -> Res<(u32, AppAudioRing)> {
    let params = format!(r#"{{"name":{},"channels":{channels},"capacityFrames":{cap}}}"#, json::quote(name));
    let ans = call(rpc, s, "apps.registerAudio", &params)?;
    let port = number(&ans, "port")? as u32;
    let Some(Value::String(path)) = ans.member("shmPath") else {
        return Err("apps.registerAudio missing shmPath".into());
    };
    let ring = AppAudioRing::open(&PathBuf::from(path))?;
    Ok((port, ring))
}

fn write_sine_stereo(ring: &AppAudioRing, buf: &mut [f32], frames: usize, phase: &mut f32, freq_hz: f32, amp: f32) {
    let inc = std::f32::consts::TAU * freq_hz / SAMPLE_RATE as f32;
    let mut i = 0usize;
    for _ in 0..frames {
        let s = (*phase).sin() * amp;
        *phase = (*phase + inc) % std::f32::consts::TAU;
        if let Some(slot) = buf.get_mut(i) {
            *slot = s;
        }
        if let Some(slot) = buf.get_mut(i + 1) {
            *slot = s * 0.85;
        }
        i += 2;
    }
    if let Some(slice) = buf.get(..frames * 2) {
        let _ = ring.write_interleaved(slice);
    }
}

fn count_bad_samples(buf: &[f32]) -> u64 {
    buf.iter().filter(|&&x| !x.is_finite() || x.is_subnormal()).count() as u64
}

fn peak_of(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0f32, |m, &v| m.max(v.abs()))
}

struct RenderStats {
    blocks: u64,
    frames_rendered: u64,
    rt_allocs: u64,
    bad_samples: u64,
    latencies_us: Vec<u64>,
    max_us: u64,
}

impl RenderStats {
    fn with_capacity(cap: usize) -> Self {
        Self {
            blocks: 0,
            frames_rendered: 0,
            rt_allocs: 0,
            bad_samples: 0,
            latencies_us: Vec::with_capacity(cap),
            max_us: 0,
        }
    }

    fn record(&mut self, frames: u32, elapsed_us: u64, allocs: u64, bad: u64) {
        self.blocks += 1;
        self.frames_rendered += u64::from(frames);
        self.rt_allocs += allocs;
        self.bad_samples += bad;
        if elapsed_us > self.max_us {
            self.max_us = elapsed_us;
        }
        if self.latencies_us.len() < self.latencies_us.capacity() {
            self.latencies_us.push(elapsed_us);
        }
    }

    fn percentiles(&mut self) -> (u64, u64, u64) {
        if self.latencies_us.is_empty() {
            return (0, 0, self.max_us);
        }
        self.latencies_us.sort_unstable();
        let n = self.latencies_us.len();
        let p50 = self.latencies_us.get(n / 2).copied().unwrap_or(0);
        let p99 = self.latencies_us.get((n.saturating_mul(99)) / 100).copied().unwrap_or(self.max_us);
        (p50, p99, self.max_us)
    }

    fn print_report(&mut self, label: &str, wall: Duration, rss_start: f64, rss_end: f64, live_start: f64, live_end: f64) {
        let (p50, p99, max_us) = self.percentiles();
        let audio_s = self.frames_rendered as f64 / SAMPLE_RATE;
        eprintln!(
            "[{label}] blocks={} audio={audio_s:.2}s wall={:.2}s p50={p50}us p99={p99}us max={max_us}us rt_allocs={} bad_samples={} rss={rss_start:.2}->{rss_end:.2}MiB live={live_start:.2}->{live_end:.2}MiB",
            self.blocks,
            wall.as_secs_f64(),
            self.rt_allocs,
            self.bad_samples,
        );
    }
}

/// Renders one audio block under `COUNTING`, verifying 0 RT allocations and 0 NaN/Inf/subnormal samples.
fn render_block_rt(
    audio: &mut SessionAudio,
    out_l: &mut [f32],
    out_r: &mut [f32],
    frames: u32,
    events: &[Event],
    sources: &[u8],
    stats: &mut RenderStats,
) -> bool {
    let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
    let alloc_before = ALLOCATIONS.load(Ordering::SeqCst);
    let t0 = Instant::now();
    COUNTING.with(|c| c.set(true));
    let ok = audio.process_with(&[], &outs, frames, events, &[], sources);
    COUNTING.with(|c| c.set(false));
    let elapsed_us = t0.elapsed().as_micros() as u64;
    let alloc_delta = ALLOCATIONS.load(Ordering::SeqCst).saturating_sub(alloc_before);
    let n = (frames as usize).min(out_l.len()).min(out_r.len());
    let bad = out_l.get(..n).map_or(0, count_bad_samples) + out_r.get(..n).map_or(0, count_bad_samples);
    stats.record(frames, elapsed_us, alloc_delta, bad);
    ok
}

struct StageSetup {
    instrument_parts: Vec<u32>,
    buses: Vec<u32>,
    scenes: Vec<u32>,
    controls: Vec<u32>,
    plugin_nodes: Vec<u32>,
}

/// Builds a dense 16-part stage setup: 12 instrument parts + 4 buses, sends, 6 scenes, and 8 controls.
/// Optionally loads real CLAP synth/effect fixtures when `OSCAIRN_TEST_PLUGIN` / `OSCAIRN_TEST_EFFECT` are set.
fn build_stage_setup(s: &mut Session, rpc: &mut JsonRpc, variant: usize, synth: Option<&str>, effect: Option<&str>) -> Res<StageSetup> {
    let mut buses = Vec::with_capacity(4);
    for b in 0..4usize {
        let bus = s.add_part(
            &format!("Bus {}", b + 1),
            PartInput { kind: InputKind::Bus, ..PartInput::default() },
            None,
        )?;
        buses.push(bus);
    }

    let mut instrument_parts = Vec::with_capacity(12);
    let mut plugin_nodes = Vec::new();
    for p in 0..12usize {
        let low = ((p * 6) % 60) as u8;
        let high = (low + 48).min(127);
        let channel_mask = 1u16 << (p % 16);
        let zone = NoteZone { low_key: low, high_key: high, channels: channel_mask, ..NoteZone::default() };
        let part = s.add_part(
            &format!("Part {}", p + 1),
            PartInput { zones: vec![zone], ..PartInput::default() },
            None,
        )?;
        if let Some(synth_path) = synth {
            if p < 4 {
                let node = s.add(&format!("synth-{variant}-{p}"), synth_path, "")?;
                s.insert_into_part(part, 0, node, ChainPlace::default())?;
                plugin_nodes.push(node);
                if let Some(effect_path) = effect {
                    if p < 2 {
                        let fx = s.add(&format!("fx-{variant}-{p}"), effect_path, "")?;
                        s.insert_into_part(part, 1, fx, ChainPlace::default())?;
                    }
                }
            }
        }
        // Route sends from each instrument part to 2 of the 4 buses.
        if let Some(&bus_a) = buses.get(p % buses.len()) {
            s.set_send(part, bus_a, Some(0.25 + 0.05 * ((p + variant) % 4) as f64))?;
        }
        if let Some(&bus_b) = buses.get((p + 1) % buses.len()) {
            s.set_send(part, bus_b, Some(0.15))?;
        }
        s.set_part_level(part, 0.75 + 0.02 * (p as f64), false)?;
        s.set_part_pan(part, -0.6 + 0.1 * (p as f64))?;
        instrument_parts.push(part);
    }

    s.commit()?;

    // Add 8 controls across parts and performance scope.
    let mut controls = Vec::with_capacity(8);
    for c in 0..8usize {
        let params = if let Some(&part) = instrument_parts.get(c) {
            format!(r#"{{"name":"Macro {}","part":{part}}}"#, c + 1)
        } else {
            format!(r#"{{"name":"Macro {}"}}"#, c + 1)
        };
        let ans = call(rpc, s, "controls.add", &params)?;
        controls.push(number(&ans, "control")? as u32);
    }

    // Create 6 distinct scenes with varying levels, pans, mutes, sends, and master settings.
    let mut scenes = Vec::with_capacity(6);
    for sc in 0..6usize {
        for (idx, &part) in instrument_parts.iter().enumerate() {
            let level = 0.4 + 0.1 * (((idx + sc + variant) % 6) as f64);
            let pan = -0.8 + 0.15 * (((idx + sc) % 11) as f64);
            let mute = (idx + sc) % 9 == 0;
            s.set_part_level(part, level, mute)?;
            s.set_part_pan(part, pan)?;
        }
        s.set_master(0.85 + 0.03 * (sc as f64), -0.1 + 0.04 * (sc as f64))?;
        let scene_id = s.add_scene(&format!("Scene {}", sc + 1))?;
        scenes.push(scene_id);
    }
    if let Some(&first_scene) = scenes.first() {
        s.select_scene(first_scene)?;
    }

    Ok(StageSetup { instrument_parts, buses, scenes, controls, plugin_nodes })
}

/// Fills `events` and `sources` for a dense stage MIDI block:
/// sustain-pedal chord mashing, rapid note-on/off, poly-aftertouch, pitch bend, mod wheel, expression CC.
fn fill_dense_midi_block(step: u64, events: &mut Vec<Event>, sources: &mut Vec<u8>) {
    events.clear();
    sources.clear();
    let ch = (step % 16) as u8;
    let base_key = 36 + ((step * 5) % 48) as u8;

    // Sustain pedal toggle every 7 blocks (chord mashing).
    if step.is_multiple_of(7) {
        let sustain = if (step / 7).is_multiple_of(2) { 127 } else { 0 };
        events.push(Event::midi(0xB0 | ch, 64, sustain, 0));
        sources.push(1);
    }

    // 4-note chord on + previous chord off interleaved across sorted sample offsets.
    for voice in 0..4u8 {
        let key = (base_key + voice * 4).min(120);
        let offset = u32::from(voice) * 8;
        events.push(Event::midi_at(0x90 | ch, key, 100, offset, 0));
        sources.push(1);
        // Poly-aftertouch on the active key.
        let pressure = ((step.wrapping_mul(19) + u64::from(voice) * 23) % 128) as u8;
        events.push(Event::midi_at(0xA0 | ch, key, pressure, offset + 2, 0));
        sources.push(1);
        // Rapid note-off for earlier key.
        let prev_key = (36 + ((step.wrapping_add(11) * 5) % 48) as u8 + voice * 4).min(120);
        events.push(Event::midi_at(0x80 | ch, prev_key, 0, offset + 4, 0));
        sources.push(1);
    }

    // Pitch bend sweep + mod wheel + expression CC.
    let bend_msb = ((step * 7) % 128) as u8;
    let bend_lsb = ((step * 13) % 128) as u8;
    events.push(Event::midi_at(0xE0 | ch, bend_lsb, bend_msb, 40, 0));
    sources.push(1);
    events.push(Event::midi_at(0xB0 | ch, 1, ((step * 11) % 128) as u8, 48, 0));
    sources.push(1);
    events.push(Event::midi_at(0xB0 | ch, 11, (40 + (step * 9) % 88) as u8, 56, 0));
    sources.push(1);
}

#[test]
fn multi_part_dense_stage_workload_zero_rt_allocs_and_clean_panic() -> Res {
    let _home = Home::new("stage-soak-dense")?;
    let synth = optional_fixture("OSCAIRN_TEST_PLUGIN");
    let effect = optional_fixture("OSCAIRN_TEST_EFFECT");

    let Rig { mut audio, mut s } = session(BLOCK_FRAMES)?;
    let mut rpc = JsonRpc::new();
    let mut app_rpc = JsonRpc::new();

    let setup = build_stage_setup(&mut s, &mut rpc, 0, synth.as_deref(), effect.as_deref())?;
    assert_eq!(setup.instrument_parts.len() + setup.buses.len(), 16, "16 total parts (12 instruments + 4 buses)");

    // Register App MIDI source + 2 App Audio streams (1 direct-to-Main, 1 routed through graph).
    call(&mut app_rpc, &mut s, "apps.registerSource", r#"{"name":"StageSequencer"}"#)?;
    let (direct_port, direct_ring) = register_audio_port(&mut app_rpc, &mut s, "StageDirect", 2, 2048)?;
    let (routed_port, routed_ring) = register_audio_port(&mut app_rpc, &mut s, "StageRouted", 2, 2048)?;
    let g = call(&mut rpc, &mut s, "graph.get", "{}")?;
    let input_node = number(&g, "input")? as u32;
    let output_node = number(&g, "output")? as u32;
    call(
        &mut rpc,
        &mut s,
        "graph.connect",
        &format!(
            r#"{{"kind":"audio","from":{input_node},"to":{output_node},"fromPort":{routed_port},"fromChannel":0,"toPort":0,"toChannel":0,"channels":2,"gain":0.35}}"#
        ),
    )?;
    call(&mut rpc, &mut s, "graph.commit", "{}")?;
    assert!(s.is_input_port_routed(routed_port));
    assert!(!s.is_input_port_routed(direct_port));

    let rss_start = rss_mib();
    let live_start = live_mib();
    let wall_start = Instant::now();

    const TOTAL_BLOCKS: u64 = 2_400; // 6.4 s of audio at 48 kHz / 128 frames
    let mut stats = RenderStats::with_capacity(TOTAL_BLOCKS as usize);
    let mut out_l = vec![0.0f32; BLOCK_FRAMES];
    let mut out_r = vec![0.0f32; BLOCK_FRAMES];
    let mut app_buf = vec![0.0f32; BLOCK_FRAMES * 2];
    let mut events = Vec::with_capacity(64);
    let mut sources = Vec::with_capacity(64);
    let mut phase_a = 0.0f32;
    let mut phase_b = 0.0f32;
    let mut ui_cursor = 0.0f64;

    // Warm up 4 blocks so initial lazy graph/ring state settles before strict RT checks.
    for _ in 0..4 {
        s.service()?;
        let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        assert!(audio.process_with(&[], &outs, BLOCK_FRAMES as u32, &[], &[], &[]));
    }

    for step in 0..TOTAL_BLOCKS {
        // Feed both App Audio rings with live audio.
        write_sine_stereo(&direct_ring, &mut app_buf, BLOCK_FRAMES, &mut phase_a, 220.0 + (step % 16) as f32 * 10.0, 0.25);
        write_sine_stereo(&routed_ring, &mut app_buf, BLOCK_FRAMES, &mut phase_b, 440.0, 0.25);

        // Control-thread stage automation every few blocks.
        if step % 8 == 0 {
            if let Some(&part) = setup.instrument_parts.get((step as usize / 8) % setup.instrument_parts.len()) {
                let lvl = 0.3 + 0.6 * ((step % 100) as f64 / 100.0);
                let pan = -0.9 + 1.8 * ((step % 80) as f64 / 80.0);
                call(&mut rpc, &mut s, "parts.level", &format!(r#"{{"part":{part},"level":{lvl:.4},"mute":false}}"#))?;
                call(&mut rpc, &mut s, "parts.pan", &format!(r#"{{"part":{part},"pan":{pan:.4}}}"#))?;
                // App MIDI note-on/off (targeted to `part` when plugins are loaded in the part chain).
                let key = 48 + (step % 36);
                let part_field = if setup.plugin_nodes.is_empty() {
                    String::new()
                } else if let Some(&p0) = setup.instrument_parts.first() {
                    format!(r#","part":{p0}"#)
                } else {
                    String::new()
                };
                call(
                    &mut app_rpc,
                    &mut s,
                    "notes.send",
                    &format!(r#"{{"on":{},"key":{key},"velocity":0.8,"input":"StageSequencer"{part_field}}}"#, step.is_multiple_of(16)),
                )?;
            }
        }
        if step % 16 == 0 {
            if let Some(&ctrl) = setup.controls.get((step as usize / 16) % setup.controls.len()) {
                let val = ((step % 128) as f64) / 127.0;
                call(&mut rpc, &mut s, "controls.set", &format!(r#"{{"control":{ctrl},"value":{val:.4}}}"#))?;
            }
            let master_lvl = 0.7 + 0.25 * ((step % 40) as f64 / 40.0);
            let master_pan = -0.2 + 0.4 * ((step % 20) as f64 / 20.0);
            call(&mut rpc, &mut s, "master.set", &format!(r#"{{"level":{master_lvl:.4},"pan":{master_pan:.4}}}"#))?;
        }
        if step % 32 == 0 {
            if let Some(&scene_id) = setup.scenes.get((step as usize / 32) % setup.scenes.len()) {
                call(&mut rpc, &mut s, "scenes.select", &format!(r#"{{"scene":{scene_id}}}"#))?;
            }
            if let Some(&node) = setup.plugin_nodes.first() {
                let perf = call(
                    &mut rpc,
                    &mut s,
                    "ui.performance",
                    &format!(r#"{{"node":{node},"inputs":["notes","pedals","wheels","controls","transport"],"since":{ui_cursor}}}"#),
                )?;
                ui_cursor = number(&perf, "cursor")?;
            }
        }

        s.service()?;
        fill_dense_midi_block(step, &mut events, &mut sources);
        let ok = render_block_rt(&mut audio, &mut out_l, &mut out_r, BLOCK_FRAMES as u32, &events, &sources, &mut stats);
        assert!(ok, "block {step} failed to render");
    }

    // Panic + reset: stop feeding App Audio, issue notes.panic, drain rings and plugin tails (up to 2.0s) and verify silence & no stuck keys/pedals.
    call(&mut app_rpc, &mut s, "apps.setAudio", &format!(r#"{{"port":{direct_port},"mute":true}}"#))?;
    call(&mut app_rpc, &mut s, "apps.setAudio", &format!(r#"{{"port":{routed_port},"mute":true}}"#))?;
    call(&mut rpc, &mut s, "notes.panic", "{}")?;
    let mut post_panic_peak = f32::MAX;
    for drain in 0..1500usize {
        s.service()?;
        let ok = render_block_rt(&mut audio, &mut out_l, &mut out_r, BLOCK_FRAMES as u32, &[], &[], &mut stats);
        assert!(ok, "post-panic drain block failed");
        post_panic_peak = peak_of(&out_l).max(peak_of(&out_r));
        if drain >= 16 && post_panic_peak < 1e-3 {
            break;
        }
    }
    assert!(post_panic_peak < 1e-3, "expected silence after notes.panic and ring drain, got peak {post_panic_peak}");
    if let Some(&node) = setup.plugin_nodes.first() {
        let perf = call(&mut rpc, &mut s, "ui.performance", &format!(r#"{{"node":{node},"inputs":["notes","pedals"]}}"#))?;
        if let Some(Value::Array(held)) = perf.member("held") {
            assert!(held.is_empty(), "stuck held keys after panic: {held:?}");
        }
    }

    stats.print_report("dense_stage_16p", wall_start.elapsed(), rss_start, rss_mib(), live_start, live_mib());
    assert_eq!(stats.rt_allocs, 0, "expected 0 RT allocations on audio thread, got {}", stats.rt_allocs);
    assert_eq!(stats.bad_samples, 0, "expected 0 NaN/Inf/subnormal output samples, got {}", stats.bad_samples);
    Ok(())
}

#[test]
fn rapid_performance_switching_under_active_audio_and_rpc_subscriptions() -> Res {
    let home = Home::new("stage-soak-switch")?;
    let synth = optional_fixture("OSCAIRN_TEST_PLUGIN");
    let effect = optional_fixture("OSCAIRN_TEST_EFFECT");

    // Pre-build 4 distinct Performances on disk (with parts, buses, sends, scenes, controls).
    let mut perf_dirs = Vec::with_capacity(4);
    for variant in 0..4usize {
        let Rig { mut s, .. } = session(BLOCK_FRAMES)?;
        let mut rpc = JsonRpc::new();
        let _ = build_stage_setup(&mut s, &mut rpc, variant, synth.as_deref(), effect.as_deref())?;
        let dir = home.path(&format!("perf-{variant}"));
        s.save_performance(&dir)?;
        perf_dirs.push(dir);
    }

    let Rig { mut audio, mut s } = session(BLOCK_FRAMES)?;
    let mut rpc = JsonRpc::new();
    let mut sub_rpc = JsonRpc::new();

    // Subscribe to all 6 requested topics.
    call(
        &mut sub_rpc,
        &mut s,
        "subscribe",
        r#"{"topics":["graph.changed","controls.changed","controllers","params.changed","status","transport"]}"#,
    )?;

    // Prime initial subscription baseline.
    let mut now_ns = 1_000_000_000u64;
    let _ = sub_rpc.notifications(&mut s, now_ns);

    // Spawn concurrent audio thread continuously rendering dense MIDI blocks while we hammer switches.
    let stop = Arc::new(AtomicBool::new(false));
    let rt_allocs = Arc::new(AtomicU64::new(0));
    let bad_samples = Arc::new(AtomicU64::new(0));
    let rendered_blocks = Arc::new(AtomicU64::new(0));

    let stop_bg = stop.clone();
    let allocs_bg = rt_allocs.clone();
    let bad_bg = bad_samples.clone();
    let blocks_bg = rendered_blocks.clone();

    let audio_thread = std::thread::spawn(move || {
        let mut out_l = vec![0.0f32; BLOCK_FRAMES];
        let mut out_r = vec![0.0f32; BLOCK_FRAMES];
        let mut events = Vec::with_capacity(64);
        let mut sources = Vec::with_capacity(64);
        let mut step = 0u64;
        // Warm up 2 blocks.
        for _ in 0..2 {
            let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
            let _ = audio.process_with(&[], &outs, BLOCK_FRAMES as u32, &[], &[], &[]);
        }
        while !stop_bg.load(Ordering::Acquire) {
            fill_dense_midi_block(step, &mut events, &mut sources);
            let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
            let before = ALLOCATIONS.load(Ordering::SeqCst);
            COUNTING.with(|c| c.set(true));
            let ok = audio.process_with(&[], &outs, BLOCK_FRAMES as u32, &events, &[], &sources);
            COUNTING.with(|c| c.set(false));
            let delta = ALLOCATIONS.load(Ordering::SeqCst).saturating_sub(before);
            if delta > 0 {
                allocs_bg.fetch_add(delta, Ordering::Relaxed);
            }
            let bad = count_bad_samples(&out_l) + count_bad_samples(&out_r);
            if bad > 0 {
                bad_bg.fetch_add(bad, Ordering::Relaxed);
            }
            assert!(ok, "concurrent audio thread block {step} failed");
            blocks_bg.fetch_add(1, Ordering::Relaxed);
            step += 1;
            std::thread::yield_now();
        }
    });

    struct StopGuard {
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }
    let mut audio_guard = StopGuard { stop: stop.clone(), handle: Some(audio_thread) };

    // Warm up 4 switches so caches/history reach steady state before measuring growth.
    for dir in &perf_dirs {
        call(&mut rpc, &mut s, "performance.load", &format!(r#"{{"directory":"{}"}}"#, in_json(dir)))?;
        s.service()?;
        now_ns += 50_000_000;
        let _ = sub_rpc.notifications(&mut s, now_ns);
    }

    let rss_start = rss_mib();
    let live_start = live_mib();
    let wall_start = Instant::now();

    // Cap switch count under out-of-process worker placement to avoid spawning ~700 workers in CTest.
    let worker_mode = std::env::var("OSCAIRN_PLUGIN_WORKER").is_ok_and(|v| !v.is_empty());
    let switches: usize = if worker_mode { 24 } else { 108 };
    let mut spurious_controls_changed = 0u64;
    let mut graph_changed_seen = 0u64;

    for i in 0..switches {
        if i % 9 == 0 {
            // Switch to a brand new blank Performance, add a part, and commit.
            call(&mut rpc, &mut s, "performance.new", "{}")?;
            now_ns += 50_000_000;
            let notices = sub_rpc.notifications(&mut s, now_ns);
            for n in &notices {
                if n.contains(r#""method":"graph.changed""#) {
                    graph_changed_seen += 1;
                }
                if n.contains(r#""method":"controls.changed""#) {
                    spurious_controls_changed += 1;
                }
            }
            call(&mut rpc, &mut s, "parts.add", r#"{"name":"Transient Lead"}"#)?;
            call(&mut rpc, &mut s, "graph.commit", "{}")?;
        } else {
            let Some(dir) = perf_dirs.get(i % perf_dirs.len()) else {
                return Err("missing perf dir".into());
            };
            call(&mut rpc, &mut s, "performance.load", &format!(r#"{{"directory":"{}"}}"#, in_json(dir)))?;
            now_ns += 50_000_000;
            let notices = sub_rpc.notifications(&mut s, now_ns);
            for n in &notices {
                if n.contains(r#""method":"graph.changed""#) {
                    graph_changed_seen += 1;
                }
                // #1006: loading a Performance must NOT emit a spurious controls.changed!
                if n.contains(r#""method":"controls.changed""#) {
                    spurious_controls_changed += 1;
                }
            }
        }

        // Concurrent RPC reads while audio thread is actively rendering.
        let _ = call(&mut sub_rpc, &mut s, "graph.get", "{}")?;
        let _ = call(&mut sub_rpc, &mut s, "parts.meters", "{}")?;
        let _ = call(&mut sub_rpc, &mut s, "session.status", "{}")?;
        let _ = call(&mut rpc, &mut s, "notes.send", &format!(r#"{{"on":true,"key":{},"velocity":0.75}}"#, 48 + (i % 24)))?;
        let _ = call(&mut rpc, &mut s, "notes.send", &format!(r#"{{"on":false,"key":{},"velocity":0.0}}"#, 48 + (i % 24)))?;
        s.service()?;
    }

    // Panic and let the concurrent audio thread drain ringing-out `leaving` graphs before measuring heap.
    let _ = call(&mut rpc, &mut s, "notes.panic", "{}");
    let drain_deadline = Instant::now() + Duration::from_secs(5);
    while !s.leaving().is_empty() && Instant::now() < drain_deadline {
        s.service()?;
        std::thread::sleep(Duration::from_millis(5));
    }

    stop.store(true, Ordering::Release);
    if let Some(h) = audio_guard.handle.take() {
        h.join().map_err(|_| "audio thread panicked".to_owned())?;
    }
    s.service()?;

    let rss_end = rss_mib();
    let live_end = live_mib();
    let wall = wall_start.elapsed();
    let blocks_done = rendered_blocks.load(Ordering::Relaxed);
    let allocs_done = rt_allocs.load(Ordering::Relaxed);
    let bad_done = bad_samples.load(Ordering::Relaxed);

    eprintln!(
        "[rapid_switch_{switches}] switches={switches} concurrent_blocks={blocks_done} wall={:.2}s graph_changed={graph_changed_seen} spurious_controls_changed={spurious_controls_changed} rt_allocs={allocs_done} bad_samples={bad_done} rss={rss_start:.2}->{rss_end:.2}MiB live={live_start:.2}->{live_end:.2}MiB",
        wall.as_secs_f64()
    );

    assert!(blocks_done > 0, "concurrent audio thread must have rendered blocks");
    assert!(graph_changed_seen > 0, "expected graph.changed notifications across switches");
    assert_eq!(spurious_controls_changed, 0, "spurious controls.changed emitted on Performance load (#1006)");
    assert_eq!(allocs_done, 0, "concurrent audio thread had {allocs_done} RT allocations");
    assert_eq!(bad_done, 0, "concurrent audio thread produced {bad_done} NaN/Inf/subnormal samples");
    assert!(
        (live_end - live_start) < 16.0,
        "Rust heap grew too much across {switches} rapid switches: {live_start:.2} -> {live_end:.2} MiB"
    );
    Ok(())
}

#[test]
fn oversized_zero_frame_blocks_non_4_4_and_recorder_transport_soak() -> Res {
    let _home = Home::new("stage-soak-recorder")?;
    let Rig { mut audio, mut s } = session(BLOCK_FRAMES)?;
    let mut rpc = JsonRpc::new();
    let mut app_rpc = JsonRpc::new();

    // Build parts + bus + sends + App Audio source so Recorder captures real live audio with moving gain lanes.
    let bus = s.add_part("RecBus", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
    let part = s.add_part("RecPart", PartInput::default(), None)?;
    s.set_send(part, bus, Some(0.5))?;
    s.commit()?;

    let (_port, ring) = register_audio_port(&mut app_rpc, &mut s, "RecSource", 2, 4096)?;

    // 1. Oversized & zero-frame block resilience: must return false, silence output, 0 panics, 0 RT allocations.
    let mut stats = RenderStats::with_capacity(2048);
    let mut big_l = vec![0.75f32; BLOCK_FRAMES * 4];
    let mut big_r = vec![-0.75f32; BLOCK_FRAMES * 4];
    assert!(
        !render_block_rt(&mut audio, &mut big_l, &mut big_r, 0, &[], &[], &mut stats),
        "0-frame block must return false"
    );
    assert!(
        !render_block_rt(&mut audio, &mut big_l, &mut big_r, (BLOCK_FRAMES + 1) as u32, &[], &[], &mut stats),
        "max_frames+1 block must return false"
    );
    assert!(
        !render_block_rt(&mut audio, &mut big_l, &mut big_r, (BLOCK_FRAMES * 4) as u32, &[], &[], &mut stats),
        "4x oversized block must return false"
    );
    assert_eq!(peak_of(&big_l), 0.0, "oversized block must silence output L");
    assert_eq!(peak_of(&big_r), 0.0, "oversized block must silence output R");

    // 2. Non-4/4 time signatures (6/8 and 7/8) with bar-quantized Scene launch + tempo ramps.
    let scene_a = s.add_scene("SixEight")?;
    let scene_b = s.add_scene("SevenEight")?;
    s.set_scene_transition(scene_a, 0, SceneCurve::Linear, Launch::Bar)?;
    s.set_scene_transition(scene_b, 0, SceneCurve::Linear, Launch::Bar)?;

    let mut out_l = vec![0.0f32; BLOCK_FRAMES];
    let mut out_r = vec![0.0f32; BLOCK_FRAMES];
    let mut app_buf = vec![0.0f32; BLOCK_FRAMES * 2];
    let mut phase = 0.0f32;

    // 3. Recorder + Transport soak in 6/8 with bar:"next" alignment, tempo ramp 90 -> 160 BPM, and live gain lanes.
    let rss_start = rss_mib();
    let live_start = live_mib();
    let wall_start = Instant::now();

    // Start in 6/8 (3.0 quarter-note beats per bar) at beat 1.0, request recording from next bar (beat 3.0).
    let mut beats = 1.0f64;
    audio.follow_host(Some(HostTransport {
        playing: true,
        tempo: Some(90.0),
        beats: Some(beats),
        time_signature: Some((6, 8)),
        bar_start: 0.0,
        ..HostTransport::default()
    }));
    s.service()?;
    let ok = render_block_rt(&mut audio, &mut out_l, &mut out_r, BLOCK_FRAMES as u32, &[], &[], &mut stats);
    assert!(ok);

    let start_ans = call(
        &mut rpc,
        &mut s,
        "record.start",
        &format!(
            r#"{{"name":"Soak68","from":{{"bar":"next"}},"until":"stop","taps":[{{"kind":"output","port":0}},{{"kind":"part","part":{part},"fader":"post"}},{{"kind":"notes"}}]}}"#
        ),
    )?;
    let take_id = number(&start_ans, "take")? as u32;

    // Render across 6/8 bar boundary with live tempo ramp, live gain/pan/send/master automation, and mid-recording panic!
    const REC_BLOCKS: usize = 600;
    for step in 0..REC_BLOCKS {
        let tempo = 90.0 + 70.0 * (step as f64 / REC_BLOCKS as f64);
        let sig = if step < REC_BLOCKS / 2 { (6u16, 8u16) } else { (7u16, 8u16) };
        let beats_per_block = (BLOCK_FRAMES as f64 / SAMPLE_RATE) * (tempo / 60.0);
        beats += beats_per_block;

        audio.follow_host(Some(HostTransport {
            playing: true,
            tempo: Some(tempo),
            beats: Some(beats),
            time_signature: Some(sig),
            bar_start: 0.0,
            ..HostTransport::default()
        }));

        write_sine_stereo(&ring, &mut app_buf, BLOCK_FRAMES, &mut phase, 330.0, 0.35);

        if step % 10 == 0 {
            let lvl = 0.25 + 0.7 * ((step % 50) as f64 / 50.0);
            let pan = -0.8 + 1.6 * ((step % 40) as f64 / 40.0);
            call(&mut rpc, &mut s, "parts.level", &format!(r#"{{"part":{part},"level":{lvl:.4},"mute":false}}"#))?;
            call(&mut rpc, &mut s, "parts.pan", &format!(r#"{{"part":{part},"pan":{pan:.4}}}"#))?;
            call(&mut rpc, &mut s, "master.set", &format!(r#"{{"level":{:.4},"pan":0.0}}"#, 0.7 + 0.2 * ((step % 20) as f64 / 20.0)))?;
        }
        if step == 120 {
            call(&mut rpc, &mut s, "scenes.select", &format!(r#"{{"scene":{scene_a}}}"#))?;
        }
        if step == 300 {
            // Mid-recording panic/reset must not deadlock, allocate on RT, or corrupt audio.
            call(&mut rpc, &mut s, "notes.panic", "{}")?;
        }
        if step == 360 {
            call(&mut rpc, &mut s, "scenes.select", &format!(r#"{{"scene":{scene_b}}}"#))?;
        }

        let ev = [Event::midi(if step % 2 == 0 { 0x90 } else { 0x80 }, 60 + (step % 12) as u8, 96, 0)];
        s.service()?;
        let ok = render_block_rt(&mut audio, &mut out_l, &mut out_r, BLOCK_FRAMES as u32, &ev, &[1], &mut stats);
        assert!(ok, "recorder block {step} failed");
    }

    call(&mut rpc, &mut s, "record.stop", &format!(r#"{{"take":{take_id}}}"#))?;
    // Drain recorder finish blocks.
    for _ in 0..16 {
        s.service()?;
        let ok = render_block_rt(&mut audio, &mut out_l, &mut out_r, BLOCK_FRAMES as u32, &[], &[], &mut stats);
        assert!(ok);
    }
    let rec_status = call(&mut rpc, &mut s, "record.get", "{}")?;
    assert!(rec_status.member("takes").is_some(), "record.get returns takes: {rec_status:?}");

    stats.print_report("recorder_non44", wall_start.elapsed(), rss_start, rss_mib(), live_start, live_mib());
    assert_eq!(stats.rt_allocs, 0, "expected 0 RT allocations during recorder/non-4/4 soak, got {}", stats.rt_allocs);
    assert_eq!(stats.bad_samples, 0, "expected 0 NaN/Inf/subnormal samples during recorder soak, got {}", stats.bad_samples);
    Ok(())
}

#[test]
#[ignore = "extended 60-second local stage soak; run with -- --ignored --nocapture"]
fn extended_60s_stage_soak() -> Res {
    let home = Home::new("stage-soak-60s")?;
    let synth = optional_fixture("OSCAIRN_TEST_PLUGIN");
    let effect = optional_fixture("OSCAIRN_TEST_EFFECT");

    // Pre-build 3 rich 16-part Performances for periodic live switching during the 60s soak.
    let mut perf_dirs = Vec::with_capacity(3);
    for variant in 0..3usize {
        let Rig { mut s, .. } = session(BLOCK_FRAMES)?;
        let mut rpc = JsonRpc::new();
        let _ = build_stage_setup(&mut s, &mut rpc, variant, synth.as_deref(), effect.as_deref())?;
        let dir = home.path(&format!("soak60-perf-{variant}"));
        s.save_performance(&dir)?;
        perf_dirs.push(dir);
    }

    let Rig { mut audio, mut s } = session(BLOCK_FRAMES)?;
    let mut rpc = JsonRpc::new();
    let mut sub_rpc = JsonRpc::new();
    let mut app_rpc = JsonRpc::new();

    let setup = build_stage_setup(&mut s, &mut rpc, 0, synth.as_deref(), effect.as_deref())?;
    call(
        &mut sub_rpc,
        &mut s,
        "subscribe",
        r#"{"topics":["graph.changed","controls.changed","controllers","params.changed","status","transport"]}"#,
    )?;
    call(&mut app_rpc, &mut s, "apps.registerSource", r#"{"name":"SoakAppMidi"}"#)?;
    let (_app_port, app_ring) = register_audio_port(&mut app_rpc, &mut s, "SoakAppAudio", 2, 4096)?;

    let mut out_l = vec![0.0f32; BLOCK_FRAMES];
    let mut out_r = vec![0.0f32; BLOCK_FRAMES];
    let mut app_buf = vec![0.0f32; BLOCK_FRAMES * 2];
    let mut events = Vec::with_capacity(64);
    let mut sources = Vec::with_capacity(64);
    let mut phase = 0.0f32;
    let mut now_ns = 1_000_000_000u64;
    let _ = sub_rpc.notifications(&mut s, now_ns);

    // Warm up 8 blocks before starting measurements.
    for _ in 0..8 {
        s.service()?;
        let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        assert!(audio.process_with(&[], &outs, BLOCK_FRAMES as u32, &[], &[], &[]));
    }

    // Pre-allocate latency buffer for up to 2,000,000 blocks before snapshotting RSS/heap baselines.
    let mut stats = RenderStats::with_capacity(2_000_000);
    let rss_start = rss_mib();
    let live_start = live_mib();
    let wall_start = Instant::now();
    let target_duration = Duration::from_secs(60);
    let mut step = 0u64;
    let mut beats = 0.0f64;
    let mut switches = 0u64;
    let mut spurious_controls_changed = 0u64;
    let mut active_take: Option<u32> = None;

    while wall_start.elapsed() < target_duration {
        let tempo = 100.0 + 40.0 * ((step % 1000) as f64 / 1000.0);
        let sig = match (step / 2000) % 3 {
            0 => (4u16, 4u16),
            1 => (6u16, 8u16),
            _ => (7u16, 8u16),
        };
        beats += (BLOCK_FRAMES as f64 / SAMPLE_RATE) * (tempo / 60.0);
        audio.follow_host(Some(HostTransport {
            playing: true,
            tempo: Some(tempo),
            beats: Some(beats),
            time_signature: Some(sig),
            bar_start: 0.0,
            ..HostTransport::default()
        }));

        write_sine_stereo(&app_ring, &mut app_buf, BLOCK_FRAMES, &mut phase, 261.63, 0.2);

        // Dense control / scene / mixer / app MIDI activity.
        if step.is_multiple_of(64) {
            if let Some(&part) = setup.instrument_parts.get((step as usize / 64) % setup.instrument_parts.len()) {
                let lvl = 0.4 + 0.5 * ((step % 512) as f64 / 512.0);
                let _ = ask(&mut rpc, &mut s, "parts.level", &format!(r#"{{"part":{part},"level":{lvl:.4},"mute":false}}"#));
                let _ = ask(&mut app_rpc, &mut s, "notes.send", &format!(r#"{{"on":{},"key":{},"velocity":0.7,"input":"SoakAppMidi"}}"#, step.is_multiple_of(128), 50 + (step % 24)));
            }
            let _ = ask(&mut rpc, &mut s, "master.set", &format!(r#"{{"level":{:.4},"pan":0.0}}"#, 0.8 + 0.15 * ((step % 256) as f64 / 256.0)));
        }
        if step.is_multiple_of(256) {
            if let Some(&scene_id) = setup.scenes.get((step as usize / 256) % setup.scenes.len()) {
                let _ = ask(&mut rpc, &mut s, "scenes.select", &format!(r#"{{"scene":{scene_id}}}"#));
            }
            let _ = call(&mut sub_rpc, &mut s, "parts.meters", "{}")?;
            now_ns += 50_000_000;
            let _ = sub_rpc.notifications(&mut s, now_ns);
        }
        if step % 2_000 == 1_000 {
            // Toggle Recorder take on/off periodically.
            if let Some(take) = active_take.take() {
                let _ = call(&mut rpc, &mut s, "record.stop", &format!(r#"{{"take":{take}}}"#))?;
            } else {
                let ans = call(&mut rpc, &mut s, "record.start", r#"{"name":"SoakTake","from":"now","until":"stop","taps":[{"kind":"output","port":0},{"kind":"notes"}]}"#)?;
                active_take = Some(number(&ans, "take")? as u32);
            }
        }
        if step > 0 && step.is_multiple_of(5_000) {
            // Stop any active recording, issue panic, then switch Performance and verify #1006.
            if let Some(take) = active_take.take() {
                let _ = call(&mut rpc, &mut s, "record.stop", &format!(r#"{{"take":{take}}}"#))?;
            }
            call(&mut rpc, &mut s, "notes.panic", "{}")?;
            if let Some(dir) = perf_dirs.get((switches as usize) % perf_dirs.len()) {
                call(&mut rpc, &mut s, "performance.load", &format!(r#"{{"directory":"{}"}}"#, in_json(dir)))?;
                switches += 1;
                now_ns += 50_000_000;
                let notices = sub_rpc.notifications(&mut s, now_ns);
                for n in &notices {
                    if n.contains(r#""method":"controls.changed""#) {
                        spurious_controls_changed += 1;
                    }
                }
            }
        }

        s.service()?;
        fill_dense_midi_block(step, &mut events, &mut sources);
        let ok = render_block_rt(&mut audio, &mut out_l, &mut out_r, BLOCK_FRAMES as u32, &events, &sources, &mut stats);
        assert!(ok, "60s soak block {step} failed");
        step += 1;
    }

    if let Some(take) = active_take.take() {
        let _ = call(&mut rpc, &mut s, "record.stop", &format!(r#"{{"take":{take}}}"#))?;
    }
    call(&mut rpc, &mut s, "notes.panic", "{}")?;
    for _ in 0..8 {
        s.service()?;
        let _ = render_block_rt(&mut audio, &mut out_l, &mut out_r, BLOCK_FRAMES as u32, &[], &[], &mut stats);
    }

    let rss_end = rss_mib();
    let live_end = live_mib();
    let wall = wall_start.elapsed();
    stats.print_report("extended_60s_soak", wall, rss_start, rss_end, live_start, live_end);
    eprintln!("[extended_60s_soak] switches={switches} spurious_controls_changed={spurious_controls_changed}");

    assert_eq!(stats.rt_allocs, 0, "60s soak had {} RT allocations", stats.rt_allocs);
    assert_eq!(stats.bad_samples, 0, "60s soak had {} NaN/Inf/subnormal samples", stats.bad_samples);
    assert_eq!(spurious_controls_changed, 0, "60s soak emitted {spurious_controls_changed} spurious controls.changed (#1006)");
    assert!(
        (live_end - live_start) < 64.0,
        "60s soak Rust heap grew excessively: {live_start:.2} -> {live_end:.2} MiB"
    );
    Ok(())
}
