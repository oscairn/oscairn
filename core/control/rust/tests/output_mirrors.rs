// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! `audio.outputMirrors` and stage-safe missing output handling (#1032):
//! - Per-output-port Main mirroring persisted in `output-mirrors.json`, applied atomically to the audio graph,
//!   exposed in `audio.outputMirrors` and `graph.get`, and broadcast via `graph` notifications.
//! - Stage-safe missing output handling: opening a multi-output Performance on a 2-out device preserves
//!   `Part.output` and `Wire.toPort` (never auto-folding to Main), keeps the unavailable route silent,
//!   and marks unavailable output wires with `"unavailableOutput": true` in `graph.get`.
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};
use oscairn_engine_core::graph::Port;

fn call(s: &mut Session, rpc: &mut JsonRpc, method: &str, params: &str) -> Res<Value> {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    let raw = rpc.dispatch(s, req.as_bytes()).ok_or("no response")?;
    json::parse(raw.as_bytes()).ok_or_else(|| format!("invalid json: {raw}"))
}

fn four_out_session() -> Res<Session> {
    Session::with_layout(
        48000.0,
        FRAMES as u32,
        vec![Port { id: 0, channels: 2 }],
        vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }],
    )
}

fn two_out_session() -> Res<Session> {
    Session::with_layout(
        48000.0,
        FRAMES as u32,
        vec![Port { id: 0, channels: 2 }],
        vec![Port { id: 0, channels: 2 }],
    )
}

#[test]
fn output_mirrors_rpc_persists_validates_and_notifies_graph() -> Res {
    let home = Home::new("output-mirrors")?;
    let mut s = four_out_session()?;
    let mut rpc = JsonRpc::new();

    // Default: no mirrors; ports report main + independent; graph.get exposes mirrorMain and usbOutput.
    assert_eq!(s.output_mirrors(), 0);
    let initial = call(&mut s, &mut rpc, "audio.outputMirrors", "{}")?;
    let result = initial.member("result").ok_or("missing result")?;
    assert_eq!(result.member("mirrors"), Some(&Value::Array(vec![])));
    let ports = match result.member("ports") {
        Some(Value::Array(a)) => a,
        other => return Err(format!("expected ports array: {other:?}")),
    };
    assert_eq!(ports.len(), 2);
    assert_eq!(ports[0].member("mode"), Some(&Value::String("main".to_owned())));
    assert_eq!(ports[1].member("mode"), Some(&Value::String("independent".to_owned())));

    s.set_usb_output_present(true);
    let g = call(&mut s, &mut rpc, "graph.get", "{}")?;
    let gr = g.member("result").ok_or("missing graph.get result")?;
    let usb = gr.member("usbOutput").ok_or("missing usbOutput in graph.get")?;
    assert_eq!(usb.member("channel"), Some(&Value::Number("0".to_owned())));
    assert_eq!(usb.member("present"), Some(&Value::Bool(true)));
    let outs = match gr.member("audioOutputs") {
        Some(Value::Array(a)) => a,
        other => return Err(format!("expected audioOutputs: {other:?}")),
    };
    assert_eq!(outs[0].member("mirrorMain"), Some(&Value::Bool(false)));
    assert_eq!(outs[1].member("mirrorMain"), Some(&Value::Bool(false)));

    // Subscribe to graph.changed topic so we verify ChangeKind::Graph notifications.
    let sub = call(&mut s, &mut rpc, "subscribe", r#"{"topics":["graph.changed"]}"#)?;
    assert!(sub.member("error").is_none());
    let _ = rpc.notifications(&mut s, 1_000_000_000);

    // Enable mirrorMain on port 1.
    let set = call(&mut s, &mut rpc, "audio.outputMirrors", r#"{"port":1,"mode":"mirrorMain"}"#)?;
    let set_r = set.member("result").ok_or("missing set result")?;
    assert_eq!(set_r.member("accepted"), Some(&Value::Bool(true)));
    assert_eq!(set_r.member("mirrors"), Some(&Value::Array(vec![Value::Number("1".to_owned())])));
    assert_eq!(s.output_mirrors(), 1 << 1);
    assert_eq!(s.graph().output_mirrors(), 1 << 1);

    let notes = rpc.notifications(&mut s, 2_000_000_000);
    assert!(notes.iter().any(|n| n.contains(r#""method":"graph.changed""#)), "expected graph.changed notification: {notes:?}");

    // graph.get reflects mirrorMain: true on port 1.
    let g2 = call(&mut s, &mut rpc, "graph.get", "{}")?;
    let outs2 = match g2.member("result").and_then(|r| r.member("audioOutputs")) {
        Some(Value::Array(a)) => a,
        other => return Err(format!("expected audioOutputs: {other:?}")),
    };
    assert_eq!(outs2[0].member("mirrorMain"), Some(&Value::Bool(false)));
    assert_eq!(outs2[1].member("mirrorMain"), Some(&Value::Bool(true)));

    // Invalid inputs are refused and leave current state untouched.
    for bad in [
        r#"{"port":0,"mode":"mirrorMain"}"#,
        r#"{"port":2,"mode":"mirrorMain"}"#,
        r#"{"port":99,"mode":"mirrorMain"}"#,
        r#"{"port":1,"mode":"main"}"#,
        r#"{"port":1}"#,
        r#"{"mode":"mirrorMain"}"#,
        r#"{"port":1,"mode":"independent","extra":true}"#,
    ] {
        let answer = call(&mut s, &mut rpc, "audio.outputMirrors", bad)?;
        assert!(answer.member("error").is_some(), "{bad} should be refused");
    }
    assert_eq!(s.output_mirrors(), 1 << 1, "refusal must not change mirrors");

    // Persistence across restart.
    let persisted = std::fs::read_to_string(home.path("home/output-mirrors.json")).map_err(|e| e.to_string())?;
    assert!(persisted.contains(r#""mirrors":[1]"#), "saved JSON: {persisted}");
    let restarted = four_out_session()?;
    assert_eq!(restarted.output_mirrors(), 1 << 1);
    assert_eq!(restarted.graph().output_mirrors(), 1 << 1);

    // Disable mirrorMain on port 1.
    let cleared = call(&mut s, &mut rpc, "audio.outputMirrors", r#"{"port":1,"mode":"independent"}"#)?;
    assert_eq!(cleared.member("result").and_then(|r| r.member("mirrors")), Some(&Value::Array(vec![])));
    assert_eq!(s.output_mirrors(), 0);
    assert_eq!(s.graph().output_mirrors(), 0);

    // Hostile / corrupt settings JSON safely falls back to 0 (and ignores bit 0 / out-of-range).
    for (kept, expected) in [
        (r#"{"mirrors":[1,3]}"#, (1 << 1) | (1 << 3)),
        (r#"{"mirrors":[0,1,64,999,"bad"]}"#, 1 << 1),
        (r#"{"mirrors":"not-an-array"}"#, 0),
        ("not json at all", 0),
        ("", 0),
    ] {
        std::fs::write(home.path("home/output-mirrors.json"), kept).map_err(|e| e.to_string())?;
        assert_eq!(four_out_session()?.output_mirrors(), expected, "{kept:?}");
    }
    Ok(())
}

/// Opening a 4-output Performance (with a Part and user wire targeting Sub port 1) on a 2-output device:
/// - Never errors during load.
/// - Preserves Part.output == 1 and Wire.toPort == 1 (NEVER auto-folds to Main!).
/// - Keeps audio routed to unavailable port 1 completely silent (never leaks into Main).
/// - Marks unavailable output wires with `"unavailableOutput": true` in `graph.get`.
/// - Preserves port 1 across save on the 2-out device and reconnects when reopened on a 4-out device.
#[test]
fn stage_safe_missing_output_preserves_route_and_stays_silent() -> Res {
    let home = Home::new("stage-safe-missing-out")?;
    let perf_dir_str = home.path("Performances/FourOut.operf");

    // 1. Build and save a 4-out Performance with a Part routed to Sub (port 1) and a direct audio wire to Sub (port 1).
    {
        let mut s4 = four_out_session()?;
        let mut rpc = JsonRpc::new();
        let added = call(&mut s4, &mut rpc, "parts.add", r#"{"name":"Click"}"#)?;
        let part_id = match added.member("result").and_then(|r| r.member("part")) {
            Some(Value::Number(n)) => n.parse::<u32>().map_err(|e| e.to_string())?,
            other => return Err(format!("missing part id: {other:?}")),
        };
        let out_res = call(&mut s4, &mut rpc, "parts.output", &format!(r#"{{"part":{part_id},"port":1}}"#))?;
        assert!(out_res.member("error").is_none(), "parts.output: {out_res:?}");

        let g4 = call(&mut s4, &mut rpc, "graph.get", "{}")?;
        let input_node = match g4.member("result").and_then(|r| r.member("input")) {
            Some(Value::Number(n)) => n.parse::<u32>().map_err(|e| e.to_string())?,
            _ => return Err("missing input node".into()),
        };
        let output_node = match g4.member("result").and_then(|r| r.member("output")) {
            Some(Value::Number(n)) => n.parse::<u32>().map_err(|e| e.to_string())?,
            _ => return Err("missing output node".into()),
        };
        let conn = call(
            &mut s4,
            &mut rpc,
            "wires.connect",
            &format!(r#"{{"kind":"audio","from":{input_node},"to":{output_node},"fromPort":0,"toPort":1}}"#),
        )?;
        assert!(conn.member("error").is_none(), "wires.connect: {conn:?}");
        call(&mut s4, &mut rpc, "graph.commit", "{}")?;

        s4.save_performance(&perf_dir_str)?;
    }

    // 2. Open on a 2-out device (only Main port 0).
    let mut s2 = two_out_session()?;
    let mut rpc = JsonRpc::new();
    s2.load_performance(&perf_dir_str, false)?;

    // Part output is preserved as 1 (never overwritten to 0).
    assert_eq!(s2.parts().len(), 1);
    assert_eq!(s2.parts()[0].output, 1, "Part.output must stay 1, never auto-folded to Main");

    // Wire toPort is preserved as 1, not connected, and marked unavailableOutput: true in graph.get.
    let g2 = call(&mut s2, &mut rpc, "graph.get", "{}")?;
    let gr2 = g2.member("result").ok_or("missing graph.get result")?;
    let outs2 = match gr2.member("audioOutputs") {
        Some(Value::Array(a)) => a,
        other => return Err(format!("expected audioOutputs: {other:?}")),
    };
    assert_eq!(outs2.len(), 1, "audioOutputs stays the real device outputs");
    let wires2 = match gr2.member("wires") {
        Some(Value::Array(a)) => a,
        other => return Err(format!("expected wires: {other:?}")),
    };
    let sub_wire = wires2
        .iter()
        .find(|w| w.member("toPort") == Some(&Value::Number("1".to_owned())))
        .ok_or("wire targeting port 1 must be preserved")?;
    assert_eq!(sub_wire.member("connected"), Some(&Value::Bool(false)), "unavailable output wire must not be connected");
    assert_eq!(sub_wire.member("unavailableOutput"), Some(&Value::Bool(true)), "unavailable output wire must flag unavailableOutput: true");

    // Audio processing on the 2-out device: input signal routed to unavailable port 1 MUST stay silent on Main!
    let mut audio2 = s2.take_audio().ok_or("no audio half")?;
    let in_l = vec![0.75f32; FRAMES];
    let in_r = vec![-0.5f32; FRAMES];
    let mut out_l = vec![0.0f32; FRAMES];
    let mut out_r = vec![0.0f32; FRAMES];
    let ins = [in_l.as_ptr(), in_r.as_ptr()];
    let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
    assert!(audio2.process_with(&ins, &outs, FRAMES as u32, &[], &[], &[]));
    assert!(out_l.iter().all(|&x| x == 0.0) && out_r.iter().all(|&x| x == 0.0), "unavailable port 1 must NEVER leak into Main Out");

    // 3. Re-saving on the 2-out device preserves port 1 when reopened on a 4-out device.
    let resaved_str = home.path("Performances/ResavedOnTwoOut.operf");
    s2.save_performance(&resaved_str)?;

    let mut s4_again = four_out_session()?;
    s4_again.load_performance(&resaved_str, false)?;
    assert_eq!(s4_again.parts()[0].output, 1, "Part.output survives save on 2-out and reload on 4-out");
    let g4_again = call(&mut s4_again, &mut rpc, "graph.get", "{}")?;
    let wires4 = match g4_again.member("result").and_then(|r| r.member("wires")) {
        Some(Value::Array(a)) => a,
        other => return Err(format!("expected wires: {other:?}")),
    };
    let sub_wire4 = wires4
        .iter()
        .find(|w| w.member("toPort") == Some(&Value::Number("1".to_owned())))
        .ok_or("wire targeting port 1 must survive reload")?;
    assert_eq!(sub_wire4.member("connected"), Some(&Value::Bool(true)), "port 1 reconnects on 4-out device");
    assert!(sub_wire4.member("unavailableOutput").is_none(), "no unavailableOutput flag when port 1 is present");

    // 4. Explicit 1-tap "Route to Main" on the 2-out device moves the Part to port 0.
    let part_id = s2.parts()[0].id;
    let reroute = call(&mut s2, &mut rpc, "parts.output", &format!(r#"{{"part":{part_id},"port":0}}"#))?;
    assert!(reroute.member("error").is_none(), "parts.output to Main: {reroute:?}");
    assert_eq!(s2.parts()[0].output, 0);
    Ok(())
}
