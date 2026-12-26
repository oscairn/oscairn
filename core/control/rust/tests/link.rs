// SPDX-License-Identifier: AGPL-3.0-or-later
//! Ableton Link in the Session (RFC 0012 step 3), over this computer's loopback: the settings, what the control protocol
//! takes, and two Sessions playing one beat. Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::session::{Assignment, AssignmentKind, ControlGroup, ControlInput, ControlInputKind, GROUP_ROLES};
use oscairn_control::JsonRpc;
use oscairn_engine_core::process::steady_ns;
use std::time::{Duration, Instant};

fn call(s: &mut Rig, method: &str, params: &str) -> String {
    JsonRpc::new().dispatch(s, format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#).as_bytes()).unwrap_or_default()
}
fn result(s: &mut Rig, method: &str, params: &str) -> Res<Value> {
    let reply = call(s, method, params);
    json::parse(reply.as_bytes()).and_then(|v| v.member("result").cloned()).ok_or(reply)
}
fn number(v: &Value, name: &str) -> f64 {
    if let Some(Value::Number(n)) = v.member(name) { n.parse().unwrap_or(f64::NAN) } else { f64::NAN }
}
/// The loopback interface's name, as `link.get` gives it.
fn loopback(s: &mut Rig) -> Res<Option<String>> {
    let state = result(s, "link.get", "{}")?;
    let Some(Value::Array(rows)) = state.member("interfaces") else { return Err("no interfaces".into()) };
    let own = rows.iter().find(|r| matches!(r.member("thisComputer"), Some(Value::Bool(true))));
    Ok(own.and_then(|r| if let Some(Value::String(name)) = r.member("name") { Some(name.clone()) } else { None }))
}
fn chosen(s: &mut Rig) -> Res<Vec<String>> {
    let state = result(s, "link.get", "{}")?;
    let Some(Value::Array(rows)) = state.member("interfaces") else { return Err("no interfaces".into()) };
    let on = rows.iter().filter(|r| matches!(r.member("chosen"), Some(Value::Bool(true))));
    Ok(on.filter_map(|r| if let Some(Value::String(name)) = r.member("name") { Some(name.clone()) } else { None }).collect())
}

#[test]
fn link_is_off_until_an_interface_is_chosen_and_kept_as_left() -> Res {
    let home = Home::new("link-settings")?;
    let file = home.0.join("home/link.json");
    let mut s = session(FRAMES)?;
    assert!(call(&mut s, "link.set", r#"{"startStopSync":true}"#).contains("-32005"), "a host that gives its blocks no time has none");
    assert!(!file.exists());
    s.open_link();
    assert_eq!(chosen(&mut s)?, Vec::<String>::new(), "off");
    for bad in [
        "{}", "[]", r#"{"interfaces":"en0"}"#, r#"{"interfaces":[1]}"#, r#"{"interfaces":[""]}"#, r#"{"interfaces":["a","a"]}"#, r#"{"interfaces":["a\nb"]}"#,
        r#"{"startStopSync":1}"#, r#"{"startStopSync":null}"#, r#"{"on":true}"#,
        &format!(r#"{{"interfaces":["{}"]}}"#, "x".repeat(257)),
        &format!(r#"{{"interfaces":[{}]}}"#, (0..17).map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(",")),
    ] {
        assert!(call(&mut s, "link.set", bad).contains("\"error\""), "{bad}");
    }
    assert!(!file.exists() && chosen(&mut s)?.is_empty(), "nothing refused is kept");
    assert!(matches!(result(&mut s, "link.set", r#"{"interfaces":["gone \"0\""],"startStopSync":true}"#)?.member("startStopSync"), Some(Value::Bool(true))));
    drop(s);
    // The next start's; an interface that is not there now is still shown, so it can be let go.
    let mut s = session(FRAMES)?;
    s.open_link();
    assert_eq!(chosen(&mut s)?, ["gone \"0\""]);
    assert!(matches!(result(&mut s, "link.get", "{}")?.member("startStopSync"), Some(Value::Bool(true))));
    result(&mut s, "link.set", r#"{"interfaces":[]}"#)?;
    drop(s);
    for damaged in ["", "{", "[]", r#"{"interfaces":[7],"startStopSync":true}"#, &"[".repeat(5000), &" ".repeat(20_000)] {
        std::fs::write(&file, damaged).map_err(|e| e.to_string())?;
        let mut s = session(FRAMES)?;
        s.open_link();
        assert!(chosen(&mut s)?.is_empty(), "damaged settings are off");
    }
    // No app's, whatever it was granted.
    let mut app = JsonRpc::new();
    app.restrict(u32::MAX as _);
    let mut s = session(FRAMES)?;
    s.open_link();
    for method in ["link.get", "link.set"] {
        let asked = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{"interfaces":["lo"]}}}}"#);
        assert!(app.dispatch(&mut s, asked.as_bytes()).unwrap_or_default().contains("is not open to apps"), "{method}");
    }
    Ok(())
}

/// Both Sessions' blocks, heard at the same times, until `done`; paced as a device's.
fn play(two: &mut [Rig; 2], what: &str, mut done: impl FnMut(&mut [Rig; 2]) -> Res<bool>) -> Res {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let now = steady_ns();
        for s in two.iter_mut() {
            s.service()?;
            let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
            s.audio.set_heard_at(now);
            assert!(s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, &[], &[], &[]), "the block renders");
        }
        if done(two)? {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(format!("timed out: {what}"));
        }
        std::thread::sleep(Duration::from_nanos((now + (FRAMES as f64 / 48000.0 * 1e9) as i64 - steady_ns()).max(0) as u64));
    }
}
fn transports(two: &mut [Rig; 2]) -> Res<[(bool, f64, f64); 2]> {
    let [a, b] = two.each_mut().map(|s| result(s, "transport.get", "{}").map(|t| (matches!(t.member("playing"), Some(Value::Bool(true))), number(&t, "tempo"), number(&t, "beat"))));
    Ok([a?, b?])
}
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.001
}

#[test]
fn two_sessions_share_tempo_bars_and_start() -> Res {
    let home = Home::new("link-two")?;
    let mut two = [session(FRAMES)?, session(FRAMES)?];
    let Some(lo) = loopback(&mut two[0])? else {
        eprintln!("no loopback interface: skipped");
        return Ok(());
    };
    let on = format!(r#"{{"interfaces":["{lo}"],"startStopSync":false}}"#);
    let performance = home.path("Slow");
    result(&mut two[1], "transport.set", r#"{"tempo":70}"#)?;
    two[1].save_performance(&performance)?;
    for s in &mut two {
        s.open_link();
    }
    for (s, (tempo, wait)) in two.iter_mut().zip([(133.0, 1), (90.0, 0)]) {
        result(s, "transport.set", &format!(r#"{{"tempo":{tempo},"playing":{}}}"#, wait == 1))?;
        result(s, "link.set", &on)?;
        std::thread::sleep(Duration::from_secs(wait)); // the first is the older session
    }
    play(&mut two, "they meet", |two| Ok(number(&result(&mut two[1], "link.get", "{}")?, "peers") >= 1.0 && near(transports(two)?[1].1, 133.0)))?;
    assert!(!transports(&mut two)?[1].0, "start/stop sync is off: only the first plays");
    result(&mut two[1], "transport.set", r#"{"playing":true}"#)?;
    play(&mut two, "it starts at the bar", |two| Ok(transports(two)?[1].0))?;
    let together = |two: &mut [Rig; 2]| -> Res<f64> {
        let [a, b] = transports(two)?;
        Ok((((a.2 - b.2 + 2.0).rem_euclid(4.0) - 2.0) * 60_000.0 / a.1).abs())
    };
    let mut blocks = 0;
    play(&mut two, "a second", |two| {
        let off = together(two)?;
        assert!(off < 1.0, "{off} ms apart");
        blocks += 1;
        Ok(blocks > 400)
    })?;
    // The tempo goes both ways, a Performance opened keeps it, and the bars hold.
    result(&mut two[1], "transport.set", r#"{"tempo":111}"#)?;
    play(&mut two, "the tempo comes over", |two| Ok(near(transports(two)?[0].1, 111.0)))?;
    two[1].load_performance(&performance, true)?;
    blocks = 0;
    play(&mut two, "half a second", |_| {
        blocks += 1;
        Ok(blocks > 200)
    })?;
    let now = transports(&mut two)?;
    assert!(near(now[0].1, 111.0) && near(now[1].1, 111.0), "{now:?}");
    // Start and stop, once both share them.
    for s in &mut two {
        result(s, "link.set", r#"{"startStopSync":true}"#)?;
        result(s, "transport.set", r#"{"playing":true}"#)?;
    }
    play(&mut two, "both play", |two| Ok(transports(two)?.iter().all(|t| t.0)))?;
    let off = together(&mut two)?;
    assert!(off < 1.0, "{off} ms apart");
    result(&mut two[0], "transport.set", r#"{"playing":false}"#)?;
    play(&mut two, "both stop", |two| Ok(transports(two)?.iter().all(|t| !t.0)))?;
    // A button assigned to play and stop (#64) is shared as the request is.
    let role = GROUP_ROLES.iter().find(|r| r.0 == "assign").map(|r| r.1).unwrap_or_default();
    let buttons = ControlGroup { role, kind: "buttons".into(), count: 1, switches: true, ..ControlGroup::default() };
    two[0].set_controllers(vec![buttons], Vec::new())?;
    two[0].assign("button:1", Assignment { kind: AssignmentKind::Transport, ..Assignment::default() }, 0, false)?;
    two[0].service()?;
    for (what, playing) in [("the button starts both", true), ("the button stops both", false)] {
        for value in [1.0, 0.0] {
            two[0].controller_control("button:1", ControlInput { kind: ControlInputKind::Switch, value });
        }
        play(&mut two, what, |two| Ok(transports(two)?.iter().all(|t| t.0 == playing)))?;
    }
    // Off: the first's tempo is its own again.
    result(&mut two[0], "link.set", r#"{"interfaces":[]}"#)?;
    result(&mut two[0], "transport.set", r#"{"tempo":60}"#)?;
    blocks = 0;
    play(&mut two, "half a second", |_| {
        blocks += 1;
        Ok(blocks > 200)
    })?;
    let now = transports(&mut two)?;
    assert!(near(now[0].1, 60.0) && near(now[1].1, 111.0), "{now:?}");
    Ok(())
}
