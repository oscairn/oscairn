// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! Virtual App audio input ports (#985 Slice 2): lock-free shared-memory ring buffers,
//! zero audio-thread allocations/locks, direct-to-Main fallback with per-app level/mute,
//! opt-in Routing through the graph, `ports.list` / `graph.get` visibility, hostile-input
//! bounds, per-client & global caps, and disconnect cleanup.
mod common;
use common::*;
use oscairn_control::app_audio::{AppAudioRing, APP_AUDIO_PORT_BASE, HEADER_BYTES, MAX_APP_AUDIO_PER_CLIENT};
use oscairn_control::json::Value;
use oscairn_control::session::{InputKind, PartInput};
use oscairn_control::JsonRpc;
use std::path::PathBuf;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

fn call(rpc: &mut JsonRpc, s: &mut Rig, method: &str, params: &str) -> Res<Value> {
    let reply = ask(rpc, s, method, params);
    result(method, &reply)
}

fn refused(rpc: &mut JsonRpc, s: &mut Rig, method: &str, params: &str) -> Option<String> {
    let reply = ask(rpc, s, method, params);
    oscairn_control::json::parse(reply.as_bytes()).and_then(|r| r.member("error").and_then(|e| e.member("code")).map(|c| format!("{c:?}")))
}

fn register_audio(rpc: &mut JsonRpc, s: &mut Rig, params: &str) -> Res<(u32, PathBuf, AppAudioRing)> {
    let ans = call(rpc, s, "apps.registerAudio", params)?;
    let port = number(&ans, "port")? as u32;
    assert!(port >= APP_AUDIO_PORT_BASE, "app audio ports start at {APP_AUDIO_PORT_BASE}: {port}");
    assert_eq!(number(&ans, "headerBytes")? as usize, HEADER_BYTES);
    let Some(Value::String(s)) = ans.member("shmPath") else {
        return Err("missing shmPath".into());
    };
    let shm_path = PathBuf::from(s);
    let ring = AppAudioRing::open(&shm_path)?;
    Ok((port, shm_path, ring))
}

fn fill_stereo(ring: &AppAudioRing, frames: usize, l: f32, r: f32) {
    let mut buf = Vec::with_capacity(frames * 2);
    for _ in 0..frames {
        buf.push(l);
        buf.push(r);
    }
    assert_eq!(ring.write_interleaved(&buf), frames);
}

#[test]
fn direct_to_main_default_and_level_mute_and_mono() -> Res {
    let _home = Home::new("app-audio-direct")?;
    let mut s = session(FRAMES)?;
    let mut app = JsonRpc::new();

    let (port, shm_path, ring) = register_audio(&mut app, &mut s, r#"{"name":"Groovebox Audio"}"#)?;
    assert!(shm_path.exists(), "shared memory file created");
    assert_eq!(ring.channels(), 2);

    // Listed in ports.list as kind "app", unrouted, and in graph.get audioInputs (for Routing screen).
    let ports = format!("{:?}", call(&mut app, &mut s, "ports.list", "{}")?);
    assert!(
        ports.contains("Groovebox Audio") && ports.contains(r#""app""#) && ports.contains("routed"),
        "ports.list exposes the app audio port: {ports}"
    );
    let graph = format!("{:?}", call(&mut app, &mut s, "graph.get", "{}")?);
    assert!(graph.contains("Groovebox Audio"), "graph.get audioInputs exposes the app audio port: {graph}");

    // Default behavior: direct-to-Main at level 1.0, unmuted, with zero RT allocations.
    fill_stereo(&ring, FRAMES * 4, 0.5, -0.25);
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(near(l[FRAMES - 1], 0.5) && near(r[FRAMES - 1], -0.25), "direct-to-Main plays stereo: L={} R={}", l[FRAMES - 1], r[FRAMES - 1]);

    // Per-app level: set to 0.5 and verify 5 ms ramp settles to half amplitude.
    call(&mut app, &mut s, "apps.setAudio", &format!(r#"{{"port":{port},"level":0.5}}"#))?;
    let mut last = (0.0f32, 0.0f32);
    for _ in 0..3 {
        let (l, r) = block(&mut s, FRAMES)?;
        last = (l[FRAMES - 1], r[FRAMES - 1]);
    }
    assert!(near(last.0, 0.25) && near(last.1, -0.125), "level 0.5 settled: L={} R={}", last.0, last.1);

    // Per-app mute: ramps smoothly to silence.
    call(&mut app, &mut s, "apps.setAudio", &format!(r#"{{"port":{port},"mute":true}}"#))?;
    fill_stereo(&ring, FRAMES * 4, 0.5, -0.25);
    for _ in 0..3 {
        let (l, r) = block(&mut s, FRAMES)?;
        last = (l[FRAMES - 1], r[FRAMES - 1]);
    }
    assert!(near(last.0, 0.0) && near(last.1, 0.0), "muted: L={} R={}", last.0, last.1);

    // Unmute restores previous level (0.5).
    call(&mut app, &mut s, "apps.setAudio", &format!(r#"{{"port":{port},"mute":false}}"#))?;
    fill_stereo(&ring, FRAMES * 4, 0.5, -0.25);
    for _ in 0..3 {
        let (l, r) = block(&mut s, FRAMES)?;
        last = (l[FRAMES - 1], r[FRAMES - 1]);
    }
    assert!(near(last.0, 0.25) && near(last.1, -0.125), "unmuted restores 0.5: L={} R={}", last.0, last.1);

    // Mono app audio port duplicates into stereo Main Output.
    call(&mut app, &mut s, "apps.unregisterAudio", &format!(r#"{{"port":{port}}}"#))?;
    let (_mono_port, _mono_path, mono_ring) = register_audio(&mut app, &mut s, r#"{"name":"Mono Synth","channels":1,"capacityFrames":512}"#)?;
    assert_eq!(mono_ring.channels(), 1);
    assert_eq!(mono_ring.capacity_frames(), 512);
    let mono_samples = vec![0.4f32; FRAMES * 2];
    assert_eq!(mono_ring.write_interleaved(&mono_samples), FRAMES * 2);
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(near(l[FRAMES - 1], 0.4) && near(r[FRAMES - 1], 0.4), "mono direct-to-Main: L={} R={}", l[FRAMES - 1], r[FRAMES - 1]);

    Ok(())
}

#[test]
fn wired_in_routing_suppresses_direct_and_unwiring_restores_direct() -> Res {
    let _home = Home::new("app-audio-routed")?;
    let mut s = session(FRAMES)?;
    let mut app = JsonRpc::new();

    let (port, _shm_path, ring) = register_audio(&mut app, &mut s, r#"{"name":"Sampler"}"#)?;
    assert!(!s.is_input_port_routed(port));

    // Unrouted: direct-to-Main plays at unity (0.8, 0.4).
    fill_stereo(&ring, FRAMES * 8, 0.8, 0.4);
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(near(l[FRAMES - 1], 0.8) && near(r[FRAMES - 1], 0.4), "unrouted direct: L={} R={}", l[FRAMES - 1], r[FRAMES - 1]);

    // Wire the App audio port in Routing to Main Output at gain 0.25.
    let g = call(&mut app, &mut s, "graph.get", "{}")?;
    let input_node = number(&g, "input")? as u32;
    let output_node = number(&g, "output")? as u32;
    call(
        &mut app,
        &mut s,
        "graph.connect",
        &format!(r#"{{"kind":"audio","from":{input_node},"to":{output_node},"fromPort":{port},"fromChannel":0,"toPort":0,"toChannel":0,"channels":2,"gain":0.25}}"#),
    )?;
    call(&mut app, &mut s, "graph.commit", "{}")?;
    assert!(s.is_input_port_routed(port), "session reports port as routed");
    let ports_reply = ask(&mut app, &mut s, "ports.list", "{}");
    assert!(ports_reply.contains(r#""routed":true"#), "ports.list reports routed:true: {ports_reply}");

    // Run 4 blocks (> 5 ms at 48 kHz) so direct-to-Main ramps to 0.0 and graph route settles at 0.25.
    let mut last = (0.0f32, 0.0f32);
    for _ in 0..4 {
        let (l, r) = block(&mut s, FRAMES)?;
        last = (l[FRAMES - 1], r[FRAMES - 1]);
    }
    assert!(
        near(last.0, 0.2) && near(last.1, 0.1),
        "wired in Routing plays through graph (0.25x) without double-mixing direct: L={} R={}",
        last.0,
        last.1
    );

    // Unwire from Routing: direct-to-Main smoothly returns to unity (0.8, 0.4).
    call(
        &mut app,
        &mut s,
        "graph.disconnect",
        &format!(r#"{{"kind":"audio","from":{input_node},"to":{output_node},"fromPort":{port},"fromChannel":0,"toPort":0,"toChannel":0,"channels":2}}"#),
    )?;
    call(&mut app, &mut s, "graph.commit", "{}")?;
    assert!(!s.is_input_port_routed(port));
    fill_stereo(&ring, FRAMES * 8, 0.8, 0.4);
    for _ in 0..4 {
        let (l, r) = block(&mut s, FRAMES)?;
        last = (l[FRAMES - 1], r[FRAMES - 1]);
    }
    assert!(near(last.0, 0.8) && near(last.1, 0.4), "unwiring restores direct-to-Main: L={} R={}", last.0, last.1);

    Ok(())
}

#[test]
fn disconnect_cleans_up_port_wires_and_unlinks_shm() -> Res {
    let _home = Home::new("app-audio-disconnect")?;
    let mut s = session(FRAMES)?;
    let mut app = JsonRpc::new();

    let (port, shm_path, ring) = register_audio(&mut app, &mut s, r#"{"name":"Transient App"}"#)?;
    let g = call(&mut app, &mut s, "graph.get", "{}")?;
    let input_node = number(&g, "input")? as u32;
    let output_node = number(&g, "output")? as u32;
    call(
        &mut app,
        &mut s,
        "graph.connect",
        &format!(r#"{{"kind":"audio","from":{input_node},"to":{output_node},"fromPort":{port},"fromChannel":0,"toPort":0,"toChannel":0,"channels":2,"gain":0.5}}"#),
    )?;
    call(&mut app, &mut s, "graph.commit", "{}")?;
    fill_stereo(&ring, FRAMES * 4, 0.6, 0.6);
    block(&mut s, FRAMES)?;

    // Drop the producer mapping first (simulating the app process exiting), then disconnect the RPC client.
    drop(ring);
    app.let_go(&mut s);

    assert!(!s.is_app_audio_port(port), "port removed immediately on disconnect");
    assert!(!s.is_input_port_routed(port), "wires from the port removed on disconnect");
    let ports_reply = ask(&mut app, &mut s, "ports.list", "{}");
    assert!(!ports_reply.contains("Transient App"), "gone from ports.list: {ports_reply}");

    // Audio thread processes a block and acknowledges the slot clear; control thread reaps the retired Arc and unlinks the file.
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(near(l[FRAMES - 1], 0.0) && near(r[FRAMES - 1], 0.0), "output is silent after disconnect");
    s.service()?;
    assert!(!shm_path.exists(), "shared memory file unlinked after audio thread ack: {}", shm_path.display());

    // Name and port slot are immediately reusable.
    let mut next_app = JsonRpc::new();
    let (reused_port, _, _) = register_audio(&mut next_app, &mut s, r#"{"name":"Transient App"}"#)?;
    assert_eq!(reused_port, port, "freed slot is reused");

    Ok(())
}

#[test]
fn hostile_samples_corrupted_indices_caps_and_permissions() -> Res {
    let _home = Home::new("app-audio-hostile")?;
    let mut s = session(FRAMES)?;
    let mut app = JsonRpc::new();

    // Invalid parameters are refused cleanly.
    for bad in [
        r#"{"name":""}"#,
        r#"{"name":"Bad\nName"}"#,
        r#"{"name":"ZeroCh","channels":0}"#,
        r#"{"name":"ThreeCh","channels":3}"#,
        r#"{"name":"TooSmall","capacityFrames":128}"#,
        r#"{"name":"NotPow2","capacityFrames":300}"#,
        r#"{"name":"TooBig","capacityFrames":131072}"#,
    ] {
        assert!(refused(&mut app, &mut s, "apps.registerAudio", bad).is_some(), "expected refusal for {bad}");
    }

    // Hostile samples (NaN, Inf, -Inf, huge) and corrupted write_pos never poison or panic the audio thread.
    let (port, _shm_path, ring) = register_audio(&mut app, &mut s, r#"{"name":"Hostile"}"#)?;
    let mut bad_samples = Vec::with_capacity(FRAMES * 2);
    for i in 0..FRAMES {
        let v = match i % 6 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => 1000.0,
            4 => -1000.0,
            _ => f32::from_bits(1), // subnormal
        };
        bad_samples.push(v);
        bad_samples.push(v);
    }
    assert_eq!(ring.write_interleaved(&bad_samples), FRAMES);
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(l.iter().chain(r.iter()).all(|&x| x == 0.0), "all hostile samples sanitized to 0.0");

    // Corrupted write_pos far ahead of read_pos snaps cleanly and outputs silence, then recovers on valid writes.
    ring.set_write_pos_raw(u64::MAX / 2);
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(l.iter().chain(r.iter()).all(|&x| x == 0.0), "corrupted ring index produces silence");
    fill_stereo(&ring, FRAMES, 0.3, -0.3);
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(near(l[FRAMES - 1], 0.3) && near(r[FRAMES - 1], -0.3), "ring recovers cleanly after corrupted index");

    // Duplicate name refused; out-of-range level refused.
    assert!(refused(&mut app, &mut s, "apps.registerAudio", r#"{"name":"Hostile"}"#).is_some(), "duplicate name refused");
    assert!(refused(&mut app, &mut s, "apps.setAudio", &format!(r#"{{"port":{port},"level":-0.1}}"#)).is_some());
    assert!(refused(&mut app, &mut s, "apps.setAudio", &format!(r#"{{"port":{port},"level":1.5}}"#)).is_some());

    // Permission isolation: play-only client cannot touch another client's port; edit client can setAudio.
    let mut play_only = JsonRpc::new();
    play_only.restrict(1); // PLAY
    assert!(refused(&mut play_only, &mut s, "apps.setAudio", &format!(r#"{{"port":{port},"mute":true}}"#)).is_some());
    assert!(refused(&mut play_only, &mut s, "apps.unregisterAudio", &format!(r#"{{"port":{port}}}"#)).is_some());
    let mut editor = JsonRpc::new();
    editor.restrict(2); // EDIT
    call(&mut editor, &mut s, "apps.setAudio", &format!(r#"{{"port":{port},"level":0.75}}"#))?;

    // Per-client cap (8) and global cap (16).
    for i in 1..MAX_APP_AUDIO_PER_CLIENT {
        call(&mut app, &mut s, "apps.registerAudio", &format!(r#"{{"name":"AppA {i}"}}"#))?;
    }
    assert!(
        refused(&mut app, &mut s, "apps.registerAudio", r#"{"name":"AppA Overflow"}"#).is_some(),
        "9th port for one client refused"
    );
    let mut client2 = JsonRpc::new();
    for i in 0..MAX_APP_AUDIO_PER_CLIENT {
        call(&mut client2, &mut s, "apps.registerAudio", &format!(r#"{{"name":"AppB {i}"}}"#))?;
    }
    let mut client3 = JsonRpc::new();
    assert!(
        refused(&mut client3, &mut s, "apps.registerAudio", r#"{"name":"Global Overflow"}"#).is_some(),
        "17th port across all clients refused"
    );

    Ok(())
}

#[test]
fn part_with_app_audio_input_resets_cleanly_on_disconnect() -> Res {
    let _home = Home::new("app-audio-part-reset")?;
    let mut s = session(FRAMES)?;
    let mut app = JsonRpc::new();

    let (port, _shm_path, _ring) = register_audio(&mut app, &mut s, r#"{"name":"Synth App"}"#)?;
    let part = s.add_part("App FX", PartInput { kind: InputKind::Audio, port, ..PartInput::default() }, None)?;
    s.commit()?;

    // App disconnects: the Part's audio input must reset to InputKind::None so future edits never fail with UNKNOWN_PORT.
    app.let_go(&mut s);
    let p = s.parts().iter().find(|p| p.id == part).ok_or("part missing")?;
    assert_eq!(p.input.kind, InputKind::None, "part audio input reset to None on app disconnect");
    assert_eq!(p.input.port, 0, "part audio port reset to 0 on app disconnect");

    // Subsequent part edit + commit succeeds cleanly.
    s.set_part_level(part, 0.75, false)?;
    s.commit()?;
    block(&mut s, FRAMES)?;
    Ok(())
}

#[test]
fn stale_client_disconnect_cannot_steal_reused_port() -> Res {
    let _home = Home::new("app-audio-no-theft")?;
    let mut s = session(FRAMES)?;

    let mut client_a = JsonRpc::new();
    client_a.restrict(1); // PLAY
    let (port_a, _path_a, _ring_a) = register_audio(&mut client_a, &mut s, r#"{"name":"App A"}"#)?;

    // Trusted shell unregisters client A's port while client A is still connected.
    let mut shell = JsonRpc::new();
    call(&mut shell, &mut s, "apps.unregisterAudio", &format!(r#"{{"port":{port_a}}}"#))?;
    block(&mut s, FRAMES)?;
    s.service()?;

    // Client B registers a new port and reuses the same port ID with a fresh monotonic seq token.
    let mut client_b = JsonRpc::new();
    client_b.restrict(1); // PLAY
    let (port_b, _path_b, ring_b) = register_audio(&mut client_b, &mut s, r#"{"name":"App B"}"#)?;
    assert_eq!(port_b, port_a, "slot and port ID were reused");

    // Stale Client A cannot modify or unregister Client B's port.
    assert!(refused(&mut client_a, &mut s, "apps.setAudio", &format!(r#"{{"port":{port_b},"mute":true}}"#)).is_some());
    assert!(refused(&mut client_a, &mut s, "apps.unregisterAudio", &format!(r#"{{"port":{port_b}}}"#)).is_some());

    // Client A disconnects: Client B's port must survive and keep playing audio.
    client_a.let_go(&mut s);
    assert!(s.is_app_audio_port(port_b), "client B's reused port survives client A's disconnect");
    fill_stereo(&ring_b, FRAMES * 2, 0.35, -0.35);
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(near(l[FRAMES - 1], 0.35) && near(r[FRAMES - 1], -0.35), "client B's audio keeps playing: L={} R={}", l[FRAMES - 1], r[FRAMES - 1]);

    Ok(())
}
