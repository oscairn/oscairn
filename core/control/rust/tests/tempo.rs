// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tempo (#471) on the Rust Session: a control drives it, live and saved; MIDI clock out follows a glide pulse by pulse; the
//! panel's TEMPO lamp blinks on the beat. Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::session::{Assignment, AssignmentKind, ControlGroup, ControlInput, ControlInputKind, DeviceRule, EndpointKind, Lamp, Lamps, MidiEndpoint, TargetKind, DEVICE_MATCHES, DEVICE_RULE_KINDS};
use oscairn_control::transport::TempoCurve;
use oscairn_control::JsonRpc;
use std::sync::{Arc, Mutex};

const RATE: f64 = 48000.0;

#[test]
fn a_control_drives_the_tempo() -> Res {
    let home = Home::new("tempo-control")?;
    let mut s = session(FRAMES)?;
    let mut rpc = JsonRpc::new();
    let id = s.add_macro("Speed", 0)?;
    let targets = |more: &str| format!(r#"{{"control":{id},"targets":[{{"kind":"tempo"{more}}}]}}"#);
    // 60 to 180 BPM, as fractions of the tempo's range, 1 to 1000.
    let (low, high) = (59.0 / 999.0, 179.0 / 999.0);
    result("controls.targets", &ask(&mut rpc, &mut s, "controls.targets", &targets(&format!(r#","start":{low},"end":{high}"#))))?;
    let tempo = |s: &mut Rig| -> Res<f64> {
        blocks(s, FRAMES, 2)?;
        Ok(s.transport_state().tempo)
    };
    s.set_macro(id, 0.0)?;
    assert_eq!(tempo(&mut s)?, 60.0);
    s.set_macro(id, 0.5)?;
    assert_eq!(tempo(&mut s)?, 120.0);
    // A panel knob assigned to the control plays it live.
    s.set_controllers(vec![ControlGroup { kind: "knobs".into(), count: 1, ..ControlGroup::default() }], vec![])?;
    s.assign("knob:1", Assignment { kind: AssignmentKind::Control, node: 0, param: 0, id }, 0, false)?;
    block(&mut s, FRAMES)?;
    for value in [0.4, 0.6, 1.0] {
        assert_eq!(s.controller_control("knob:1", ControlInput { kind: ControlInputKind::Absolute, value }), value > 0.5, "played once it picked the value up");
    }
    assert_eq!(tempo(&mut s)?, 180.0, "the knob at its end");

    let part = s.add_part("Keys", Default::default(), None)?;
    s.commit()?;
    let folder = home.path("saved");
    s.save_performance(&folder)?;
    s.set_macro_targets(id, &[])?;
    s.load_performance(&folder, false)?;
    let id = s.macros().first().ok_or("no control")?.id;
    s.set_macro(id, 0.25)?;
    assert_eq!(tempo(&mut s)?, 90.0, "saved and loaded with its range");

    let refused = |s: &mut Rig, rpc: &mut JsonRpc, params: &str| ask(rpc, s, "controls.targets", params).contains("\"error\"");
    assert!(refused(&mut s, &mut rpc, &format!(r#"{{"control":{id},"targets":[{{"kind":"tempo","relative":true}}]}}"#)), "a relative tempo");
    s.import_performance(&folder, &[], &[])?;
    let brought: Vec<_> = s.macros().iter().filter(|m| m.targets.iter().any(|t| t.kind == TargetKind::Tempo && t.end == high)).collect();
    assert_eq!(brought.len(), 2, "imported beside the first");
    let own = s.add_macro("Own", part)?;
    assert!(refused(&mut s, &mut rpc, &format!(r#"{{"control":{own},"targets":[{{"kind":"tempo"}}]}}"#)), "a part's control");
    Ok(())
}

/// Each pulse where the tempo's own curve puts it: a glide from 60 to 180 BPM over four seconds, integrated here apart from the
/// engine, 24 pulses a beat.
#[test]
fn clock_out_follows_a_glide() -> Res {
    let _home = Home::new("tempo-clock")?;
    let mut s = session(FRAMES)?;
    s.set_midi_outputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 3, name: "TR-8S".into(), port: 0 }]);
    let at = |list: &[&str], name: &str| list.iter().position(|n| *n == name).unwrap_or(usize::MAX);
    let mut rule = DeviceRule::default();
    (rule.kind, rule.matching, rule.pattern) = (at(&DEVICE_RULE_KINDS, "usbNamed"), at(&DEVICE_MATCHES, "contains"), "TR".into());
    s.set_clock_outputs(vec![rule])?;
    s.set_tempo(60.0)?;
    block(&mut s, FRAMES)?;
    s.set_playing(true);
    s.ramp_tempo(180.0, 4.0, TempoCurve::Linear)?;
    let (mut pulses, mut now) = (Vec::new(), 0f64);
    while now < 5.0 * RATE {
        block(&mut s, FRAMES)?;
        pulses.extend(s.audio.midi_output().iter().filter(|m| m.bytes.first() == Some(&0xf8)).map(|m| now + f64::from(m.time)));
        now += FRAMES as f64;
    }
    // Beats after t seconds: 1 beat a second, rising by half a beat a second each second, up to 3.
    let beats = |t: f64| if t < 4.0 { t + 0.25 * t * t } else { 8.0 + 3.0 * (t - 4.0) };
    assert_eq!(pulses.len(), (beats(5.0) * 24.0) as usize, "24 a beat, none missed or doubled");
    let worst = pulses.iter().enumerate().map(|(i, at)| (beats(at / RATE) - i as f64 / 24.0).abs()).fold(0.0, f64::max);
    // The tempo steps once a block: at most half a block's rise behind, summed over the glide.
    assert!(worst < 0.004, "every pulse within 0.004 of a beat of the curve: {worst}");
    let apart: Vec<f64> = pulses.iter().zip(pulses.iter().skip(1)).map(|(a, b)| b - a).collect();
    let (first, last) = (apart.first().copied().unwrap_or(0.0), apart.last().copied().unwrap_or(0.0));
    assert!((first - 2000.0).abs() < 25.0 && (last - RATE / 72.0).abs() <= 1.0, "from 60 to 180 BPM: {first} to {last}");
    Ok(())
}

#[test]
fn the_tempo_lamp_blinks_on_the_beat() -> Res {
    let _home = Home::new("tempo-lamp")?;
    let mut s = session(FRAMES)?;
    let lit = Arc::new(Mutex::new(Vec::new()));
    let seen = lit.clone();
    s.set_lamp_host(Some(Box::new(move |lamps: &[Lamp]| {
        seen.lock().map_err(|e| e.to_string())?.extend(lamps.iter().filter(|l| l.control == "tempo").map(|l| l.on));
        Ok(Lamps { supported: true, ..Lamps::default() })
    })));
    let lamps = || lit.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
    blocks(&mut s, FRAMES, 10)?;
    assert_eq!(lamps(), [false], "off once on startup, and not said again");
    s.set_tempo(120.0)?;
    s.set_playing(true);
    let beat = (RATE / 2.0) as usize / FRAMES;
    blocks(&mut s, FRAMES, beat * 3 - beat / 2)?;
    assert_eq!(lamps(), [true, false, true, false, true, false], "once a beat, off between");
    blocks(&mut s, FRAMES, beat / 2 + 4)?;
    assert_eq!(lamps(), [true]);
    s.set_playing(false);
    blocks(&mut s, FRAMES, beat * 2)?;
    assert_eq!(lamps(), [false], "out when it stops");
    Ok(())
}
