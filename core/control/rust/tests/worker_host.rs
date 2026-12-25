// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_host.cpp on the Rust engine's worker host (RFC 0010 step 2): a plugin in a worker process renders exactly what it renders in the
//! engine, with the same metadata, parameters, output events and state; a parameter info rescan in the worker reaches the engine; the
//! engine.timing round trips, the allowance per block, the plugin's own window (edited while audio plays, also over a restart of its worker,
//! RFC 0019 step 4), CLAP's render mode, oscairn.assets' library_root and a worker writing huge sizes into the shared block.
//! The C++ test's "a plugin asleep in a worker reports sleep" is worker_sleep.rs's first case.
//! Its own test binary: the environment and the placement policy are the process's.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use clap_sys::events::{clap_event_note, clap_event_param_value, clap_event_transport, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_END, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE, CLAP_EVENT_TRANSPORT};
use common::*;
use oscairn_clap_host::event::Event;
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::{load_in_worker, placement_policy};
use std::time::{Duration, Instant};

fn remote(worker: &str, path: &str, id: &str, rate: f64, frames: u32, offline: bool) -> Res<Plugin> {
    let mut policy = placement_policy();
    policy.worker = worker.into();
    policy.hosts = 0;
    policy.chain = false;
    Ok(Plugin::Worker(Box::new(load_in_worker(&policy, path, id, rate, frames, offline, 0, None).map_err(|f| f.message)?)))
}
/// In this process (the policy names no worker).
fn local(path: &str, id: &str, rate: f64, frames: u32, offline: bool) -> Res<Plugin> {
    Plugin::load(path, id, rate, frames, offline, 0, None).map_err(|f| f.message)
}
#[allow(unsafe_code)] // Plugin::process's raw buffers, ours for the call
fn run(p: &Plugin, input: &[Vec<f32>], output: &mut [Vec<f32>], frames: u32, events: &[Event], transport: Option<&clap_event_transport>) -> bool {
    let ins: Vec<*const f32> = input.iter().map(|c| c.as_ptr()).collect();
    let outs: Vec<*mut f32> = output.iter_mut().map(|c| c.as_mut_ptr()).collect();
    let t = transport.map_or(std::ptr::null(), std::ptr::from_ref);
    // SAFETY: buffers of `frames` each, the events as many as given, all kept until the call returns.
    unsafe { p.process(ins.as_ptr(), ins.len() as u32, outs.as_ptr(), outs.len() as u32, frames, events.as_ptr(), events.len() as u32, t) }
}
fn channels(p: &Plugin, input: bool) -> u32 {
    p.ports(input, |ps| ps.iter().map(|x| x.channels).sum())
}
fn note(on: bool, key: i32, velocity: f64, frame: u32) -> Event {
    Event::note(on, key, velocity, frame, 0, 0, -1)
}

/// Field by field: events carry alignment padding (a note's between key and velocity) that a plugin may leave uninitialized, which
/// differs between processes.
#[allow(unsafe_code)] // the event's bytes as the struct its type says
fn same_event(x: &Event, y: &Event) -> bool {
    let (a, b) = (x.header(), y.header());
    if a.size != b.size || a.time != b.time || a.space_id != b.space_id || a.type_ != b.type_ || a.flags != b.flags {
        return false;
    }
    let size = a.size as usize;
    if a.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return x.bytes[..size] == y.bytes[..size];
    }
    // SAFETY: 64 aligned bytes hold any of these structs; every bit pattern is valid for them.
    unsafe {
        match a.type_ {
            CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE | CLAP_EVENT_NOTE_END => {
                let (m, n) = (&*x.bytes.as_ptr().cast::<clap_event_note>(), &*y.bytes.as_ptr().cast::<clap_event_note>());
                m.note_id == n.note_id && m.port_index == n.port_index && m.channel == n.channel && m.key == n.key && m.velocity == n.velocity
            }
            CLAP_EVENT_PARAM_VALUE => {
                // the cookie is a pointer in each process
                let (m, n) = (&*x.bytes.as_ptr().cast::<clap_event_param_value>(), &*y.bytes.as_ptr().cast::<clap_event_param_value>());
                m.param_id == n.param_id && m.note_id == n.note_id && m.port_index == n.port_index && m.channel == n.channel && m.key == n.key && m.value == n.value
            }
            _ => x.bytes[..size] == y.bytes[..size], // MIDI: the port and the three bytes, no padding
        }
    }
}

fn compare(worker: &str, path: &str, dir: &std::path::Path) -> Res {
    const RATE: f64 = 44100.0;
    const FRAMES: u32 = 128;
    let (local, remote) = (local(path, "", RATE, FRAMES, true)?, remote(worker, path, "", RATE, FRAMES, true)?);
    let name = std::path::Path::new(path).file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(local.descriptor(|d| d.id.clone()), remote.descriptor(|d| d.id.clone()), "{name}: descriptor");
    let (lp, rp) = (local.parameters(<[_]>::to_vec), remote.parameters(<[_]>::to_vec));
    assert_eq!(lp.len(), rp.len(), "{name}: parameters");
    // The same metadata on both sides, editor hints included (the Basic Synth gives them).
    for (a, b) in lp.iter().zip(&rp) {
        assert!(
            a.id == b.id
                && a.name == b.name
                && a.module == b.module
                && a.widget == b.widget
                && a.priority == b.priority
                && a.range_high == b.range_high
                && a.group == b.group
                && a.role == b.role
                && a.view == b.view
                && a.field == b.field
                && a.index == b.index
                && a.algorithms == b.algorithms
                && a.seconds == b.seconds,
            "{name}: parameter {:?} and its hints cross the worker",
            a.name
        );
    }
    assert!(channels(&local, true) == channels(&remote, true) && channels(&local, false) == channels(&remote, false), "{name}: ports");
    assert!(local.note_input_ports() == remote.note_input_ports() && local.note_output_ports() == remote.note_output_ports(), "{name}: note ports");

    let (ni, no) = (channels(&local, true) as usize, channels(&local, false) as usize);
    let mut input = vec![vec![0f32; FRAMES as usize]; ni];
    let (mut a, mut b) = (vec![vec![0f32; FRAMES as usize]; no], vec![vec![0f32; FRAMES as usize]; no]);
    let writable = lp.iter().find(|p| p.flags & clap_sys::ext::params::CLAP_PARAM_IS_READONLY == 0);
    let (mut phase, mut events, mut same, mut energy) = (0u64, 0usize, true, 0f64);
    let mut transport: clap_event_transport = unsafe_zeroed();
    transport.header = clap_sys::events::clap_event_header {
        size: size_of::<clap_event_transport>() as u32,
        time: 0,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        type_: CLAP_EVENT_TRANSPORT,
        flags: 0,
    };
    transport.flags = clap_sys::events::CLAP_TRANSPORT_IS_PLAYING
        | clap_sys::events::CLAP_TRANSPORT_HAS_TEMPO
        | clap_sys::events::CLAP_TRANSPORT_HAS_BEATS_TIMELINE
        | clap_sys::events::CLAP_TRANSPORT_HAS_SECONDS_TIMELINE
        | clap_sys::events::CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
    transport.tempo = 120.0;
    transport.tsig_num = 4;
    transport.tsig_denom = 4;
    for block in 0..300u32 {
        for i in 0..FRAMES as usize {
            for (c, ch) in input.iter_mut().enumerate() {
                ch[i] = (0.01 * phase as f64 * (c + 1) as f64).sin() as f32;
            }
            phase += 1;
        }
        let mut ev = Vec::new();
        match block {
            3 => ev.push(note(true, 60, 0.8, 17)),
            5 => ev.push(note(true, 67, 0.5, 0)),
            120 => ev.push(note(false, 60, 0.0, 99)),
            200 => ev.push(note(false, 67, 0.0, 3)),
            _ => {}
        }
        if let (Some(w), 40) = (writable, block) {
            let v = w.minimum + 0.3 * (w.maximum - w.minimum);
            let value = if w.flags & clap_sys::ext::params::CLAP_PARAM_IS_STEPPED != 0 { v.round() } else { v };
            assert!(local.set_parameter(w.id, value) && remote.set_parameter(w.id, value), "{name}: set parameter");
        }
        let seconds = f64::from(block) * f64::from(FRAMES) / RATE;
        transport.song_pos_seconds = (seconds * clap_sys::fixedpoint::CLAP_SECTIME_FACTOR as f64) as i64;
        transport.song_pos_beats = (seconds * 2.0 * clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR as f64) as i64;
        transport.bar_start = ((seconds * 2.0 / 4.0).floor() * 4.0 * clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR as f64) as i64;
        transport.bar_number = (seconds * 2.0 / 4.0) as i32;
        let ok_a = run(&local, &input, &mut a, FRAMES, &ev, Some(&transport));
        let ok_b = run(&remote, &input, &mut b, FRAMES, &ev, Some(&transport));
        assert_eq!(ok_a, ok_b, "{name}: process result, block {block}");
        same = same && a == b;
        energy += a.iter().flatten().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>();
        let (ea, eb) = (local.output_events().to_vec(), remote.output_events().to_vec());
        assert_eq!(ea.len(), eb.len(), "{name}: output event count, block {block}");
        same = same && ea.iter().zip(&eb).all(|(x, y)| same_event(x, y));
        events += ea.len();
        local.service();
        remote.service();
    }
    assert!(same, "{name}: identical audio and events");
    if let Some(w) = writable {
        assert!(local.parameter_value(w.id) == remote.parameter_value(w.id), "{name}: parameter value after the block");
        assert!(local.parameter_text(w.id, w.default_value) == remote.parameter_text(w.id, w.default_value), "{name}: parameter text");
    }
    if remote.supports_state() {
        let _ = std::fs::remove_dir_all(dir);
        remote.save_state(dir.to_str().unwrap()).map_err(|f| f.message)?;
        local.load_state(dir.to_str().unwrap()).map_err(|f| f.message)?;
        assert!(dir.join("state.clap").exists(), "{name}: worker saved state");
    }
    remote.panic();
    let (r, l) = (run(&remote, &input, &mut b, FRAMES, &[], None), run(&local, &input, &mut a, FRAMES, &[], None));
    assert_eq!(r, l, "{name}: process after panic");
    assert!(events > 0 || energy > 0.0, "{name}: the comparison must cover sound or events");
    eprintln!("{name}: {ni} in, {no} out, audio energy {energy:.3e}, {events} output events, identical: {same}");
    Ok(())
}
#[allow(unsafe_code)] // plain old data, all zeros valid
fn unsafe_zeroed<T>() -> T {
    // SAFETY: only used for the CLAP event structs, which are plain old data.
    unsafe { std::mem::zeroed() }
}

#[test]
fn a_plugin_in_a_worker_renders_what_it_renders_in_the_engine() -> Res {
    let Some([worker, a, b, c, d, e, f]) = fixtures([
        "OSCAIRN_VERSIONS_WORKER",
        "OSCAIRN_TEST_FIXTURE_V1",
        "OSCAIRN_TEST_AUDIO",
        "OSCAIRN_TEST_TRANSPOSE",
        "OSCAIRN_TEST_MIDI_DELAY",
        "OSCAIRN_TEST_SEQUENCER",
        "OSCAIRN_TEST_PLUGIN",
    ]) else {
        return Ok(());
    };
    let home = Home::new("worker-state")?;
    place("", 0);
    for path in [&a, &b, &c, &d, &e, &f] {
        compare(&worker, path, &home.0)?;
    }
    Ok(())
}

/// The sizes the shared block carries (maxFrames, inputChannels, outputChannels) are the engine's own: a worker that writes huge numbers
/// into them after every block (the size-hostile worker) must not make the engine's audio thread read or write past the shared mapping,
/// and the plugin must still render exactly what it renders in the engine.
#[test]
fn a_worker_writing_huge_sizes_into_the_shared_block_is_ignored() -> Res {
    let Some([hostile, fixture]) = fixtures(["OSCAIRN_TEST_SIZE_HOSTILE", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("worker-host-sizes")?;
    place("", 0);
    const FRAMES: u32 = 64;
    let (local, remote) = (local(&fixture, "org.kick.test.effect", 48000.0, FRAMES, true)?, remote(&hostile, &fixture, "org.kick.test.effect", 48000.0, FRAMES, true)?);
    assert!(local.set_parameter(7, 0.25) && remote.set_parameter(7, 0.25), "set the gain in the size-hostile worker");
    let n = FRAMES as usize;
    let mut input = vec![vec![0f32; n]; 2];
    let (mut a, mut b) = (vec![vec![0f32; n]; 2], vec![vec![0f32; n]; 2]);
    for block in 0..20usize {
        let (left, right) = input.split_at_mut(1);
        for (i, (l, r)) in left[0].iter_mut().zip(right[0].iter_mut()).enumerate() {
            *l = (0.05 * (block * n + i) as f64).sin() as f32;
            *r = (0.03 * (block * n + i) as f64).cos() as f32;
        }
        assert!(run(&local, &input, &mut a, FRAMES, &[], None) && run(&remote, &input, &mut b, FRAMES, &[], None), "block {block} through the size-hostile worker");
        assert!(a == b, "block {block}: the size-hostile worker's output matches the engine's");
    }
    assert!(remote.worker().is_some_and(|w| w.failure().is_empty()), "the size-hostile worker kept running");
    Ok(())
}

/// A worker's audio thread flushes subnormal numbers to zero, as the graph's block does in the engine (#852).
#[test]
fn a_worker_flushes_subnormal_numbers() -> Res {
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("worker-host-subnormal")?;
    place("", 0);
    const FRAMES: u32 = 64;
    let input = vec![vec![f32::MIN_POSITIVE / 4.0; FRAMES as usize]; 3];
    let play = |p: &Plugin| {
        let mut out = vec![vec![-1f32; FRAMES as usize]; 3];
        assert!(run(p, &input, &mut out, FRAMES, &[], None), "renders");
        out[0][0] // the main input and ten times the side's
    };
    let id = "org.oscairn.test.audio-ports";
    assert!(play(&local(&fixture, id, 48000.0, FRAMES, true)?) > 0.0, "the plugin alone, on this thread, keeps them");
    assert_eq!(play(&remote(&worker, &fixture, id, 48000.0, FRAMES, true)?), 0.0, "in a worker they are flushed");
    Ok(())
}

/// engine.timing's round trips: every block handed to the worker is timed once, the first WARMUP_BLOCKS as startup; a reset starts a new
/// window at the next block.
#[test]
fn round_trips_are_timed_once_a_block() -> Res {
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("worker-host-timing")?;
    place("", 0);
    const FRAMES: u32 = 64;
    let remote = remote(&worker, &fixture, "org.kick.test.sleep", 48000.0, FRAMES, true)?; // no budget to miss on a busy machine
    let mut out = vec![vec![0f32; FRAMES as usize]; 2];
    let parts = remote.worker().expect("a plugin in a worker times its round trips").timing();
    let warm = u64::from(oscairn_engine_core::timing::WARMUP_BLOCKS);
    for _ in 0..warm + 10 {
        run(&remote, &[], &mut out, FRAMES, &[], None);
    }
    let t = parts.round_trip.read();
    // Its parts, each block once: when the engine came for it, the worker's wake-up and its run.
    for part in [&parts.collect, &parts.wake, &parts.run] {
        let p = part.read();
        assert!(p.startup.count() == warm && p.steady.count() == 10 && p.steady.max_ns >= 0, "each part of the round trip is timed once a block");
    }
    assert!(parts.run.read().steady.max_ns > 0 && parts.run.read().steady.max_ns <= t.steady.max_ns, "the worker's run takes some time, within the round trip");
    assert!(t.startup.count() == warm && t.steady.count() == 10, "the first blocks are startup, the rest steady: {}, {}", t.startup.count(), t.steady.count());
    assert!(t.startup.max_ns > 0 && t.steady.max_ns > 0 && t.seconds > 0.0, "each round trip takes some time");
    parts.round_trip.reset();
    assert_eq!(parts.round_trip.read().steady.count(), 0, "a reset reads empty until the next block");
    run(&remote, &[], &mut out, FRAMES, &[], None);
    let t = parts.round_trip.read();
    assert!(t.steady.count() == 1 && t.startup.count() == 0, "then holds that block alone");
    Ok(())
}

/// The allowance per block is half the period of the blocks the engine runs, not of the most a block can be (the engine's buffers hold 512
/// frames; a device's period is 128): the maximum until a block length comes twice in a row, then that length; an odd tail does not move
/// it; an override (OSCAIRN_WORKER_BUDGET_US) stays.
#[test]
fn the_allowance_is_half_the_period_of_the_running_block_length() -> Res {
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("worker-host-allowance")?;
    place("", 0);
    const MAXIMUM: u32 = 512;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    let remote = remote(&worker, &fixture, "org.kick.test.sleep", 48000.0, MAXIMUM, false)?;
    let mut out = vec![vec![0f32; MAXIMUM as usize]; 2];
    let allowance = |p: &Plugin| p.worker().unwrap().worker_statistics().allowanceMicroseconds;
    let mut play = |frames: u32, blocks: u32| {
        for _ in 0..blocks {
            run(&remote, &[], &mut out, frames, &[], None);
        }
        allowance(&remote)
    };
    assert!((allowance(&remote) - 5333.3).abs() < 1.0, "before any block, half the period of the most a block can be");
    assert!((play(128, 1) - 5333.3).abs() < 1.0, "one block of another length does not move it");
    assert!((play(128, 1) - 1333.3).abs() < 1.0, "the length twice in a row is the running one: half its period");
    assert!((play(1, 1) - 1333.3).abs() < 1.0 && (play(128, 2) - 1333.3).abs() < 1.0, "a callback's odd tail does not move it");
    assert!((play(256, 2) - 2666.7).abs() < 1.0, "another running length: its half period");
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("2000"));
    let fixed = self::remote(&worker, &fixture, "org.kick.test.sleep", 48000.0, MAXIMUM, false)?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    for _ in 0..4 {
        run(&fixed, &[], &mut out, 128, &[], None);
    }
    assert!((allowance(&fixed) - 2000.0).abs() < 1.0, "an override is the allowance whatever the block length");
    Ok(())
}
/// The stepped fixture's mode 3 hides its Toggle with an info rescan, which the plugin's host takes in place; through the worker the
/// engine's side sees the new info and a new revision. With `tabs` the fixture declares pages, tabs and icons, and its mode 3 has a
/// default of its own (#175); its worker is killed at the end.
fn rescan(tabs: bool) -> Res {
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("worker-host-rescan")?;
    if tabs {
        fixture_env("KICK_FIXTURE_UI_TABS", Some("1")); // the worker's too
    }
    place("", 0);
    const FRAMES: u32 = 64;
    let remote = remote(&worker, &fixture, "org.kick.test.stepped", 48000.0, FRAMES, true)?;
    let last_tab = || remote.descriptor(|d| d.editor.tabs.last().map(|(id, parent, name)| format!("{} {id}<{parent} {}", d.editor.tabs.len(), name.to_string_lossy())).unwrap_or_default());
    if tabs {
        use oscairn_clap_sys::oscairn_icon::*;
        let placed = remote.descriptor(|d| d.editor.params.clone());
        let icons = [OSCAIRN_ICON_SINE, OSCAIRN_ICON_SAW, 0, OSCAIRN_ICON_NOISE, 0].map(|i| i as u8);
        let crossed = last_tab() == "4 12<1 Modes" && placed.len() == 3 && placed[0].1 == 1 && placed[2] == (9, 12, icons.to_vec());
        assert!(crossed, "the declared pages, tabs and icons cross the worker: {} {placed:?}", last_tab());
    }
    let parameter = |id: u32| remote.parameters(|ps| ps.iter().find(|p| p.id == id).cloned());
    let revision = remote.revision();
    let toggle = parameter(8).ok_or("no Toggle")?;
    assert!(toggle.id == 8 && toggle.flags & clap_sys::ext::params::CLAP_PARAM_IS_HIDDEN == 0, "the Toggle shows at first");
    let mode = parameter(9).ok_or("no mode")?;
    assert!(
        toggle.view == 1
            && toggle.field == 32
            && toggle.seconds == [0.25, 2.0]
            && toggle.index == 2
            && mode.field == 96
            && mode.algorithms.len() == 5
            && mode.algorithms[1][0] == 2,
        "its view and the algorithm's routings cross the worker"
    );
    let mut out = vec![vec![0f32; FRAMES as usize]; 2];
    assert!(remote.set_parameter(9, 3.0) && run(&remote, &[], &mut out, FRAMES, &[], None), "choose mode 3");
    for _ in 0..50 {
        if remote.revision() != revision {
            break;
        }
        remote.service();
        std::thread::sleep(Duration::from_millis(2));
    }
    let toggle = parameter(8).ok_or("no Toggle")?;
    assert!(
        remote.revision() != revision && toggle.flags & clap_sys::ext::params::CLAP_PARAM_IS_HIDDEN != 0 && toggle.group == 5 && remote.parameter_value(9) == 3.0,
        "the rescan in the worker hides the Toggle on the engine's side, with a new revision"
    );
    if !tabs {
        return Ok(());
    }
    assert!(toggle.default_value == 1.0 && remote.parameter_value(8) == 0.0 && last_tab() == "4 12<1 Mode 3", "with the mode's default and tabs: {}", last_tab());
    // Its worker killed: the one started again describes the plugin as the first did, so it is the same plugin, declared tabs included.
    let worker = remote.worker().ok_or("no worker")?;
    oscairn_engine_core::kill_worker(worker.worker_pid());
    for _ in 0..1500 {
        if worker.worker_statistics().restarts != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(worker.worker_statistics().restarts == 1 && remote.failure().is_empty(), "a plugin that declares tabs is restarted: {}", remote.failure());
    fixture_env("KICK_FIXTURE_UI_TABS", None);
    Ok(())
}
#[test]
fn a_rescan_in_the_worker_reaches_the_engine() -> Res {
    rescan(false)
}
/// Apart from the recorded transcripts (tools/worker-host-vectors.sh), which the C++ made before a plugin could declare tabs.
#[test]
#[ignore = "CTest's control-rust-timing runs it"]
fn declared_tabs_and_icons_cross_the_worker_and_outlive_it() -> Res {
    rescan(true)
}

/// The plugin's own window (RFC 0019), shown by the worker: the fixture's effect floats one, so nothing is drawn; the synth has none.
/// The worker keeps answering while it is open.
#[test]
fn a_plugins_window_is_shown_by_its_worker() -> Res {
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("worker-host-window")?;
    place("", 0);
    let effect = remote(&worker, &fixture, "org.kick.test.effect", 48000.0, 64, false)?;
    let synth = remote(&worker, &fixture, "org.kick.test.synth", 48000.0, 64, false)?;
    assert!(effect.has_window() && !synth.has_window(), "the effect has a window, the synth none");
    assert!(synth.show_window(true, "Synth").is_err(), "a plugin without a window refuses to show one");
    effect.show_window(true, "KICK effect · Lead").map_err(|f| f.message)?;
    effect.service();
    assert!(effect.set_parameter(7, 0.25) && effect.parameter_value(7) == 0.25, "the worker answers with the window open");
    effect.show_window(true, "KICK effect · Bass").map_err(|f| f.message)?;
    effect.show_window(false, "").map_err(|f| f.message)?;
    effect.show_window(true, "KICK effect").map_err(|f| f.message)?;
    drop(effect); // the node goes, and its window with it
    Ok(())
}

/// RFC 0019 step 4's gate: a plugin's window opens, edits and closes without stopping audio, also when its worker restarts. The fixture
/// turns its gain up from its window's timer. Its worker runs that by itself: nothing here calls service() while it plays, as an engine's
/// slow services must not hold a window up. A block the window made late would be silent.
#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
#[allow(unsafe_code)] // kill(2) of the worker
fn a_window_edits_while_audio_plays_also_over_a_restart() -> Res {
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::SeqCst};
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("worker-host-editing")?;
    place("", 0);
    const FRAMES: u32 = 128;
    fixture_env("KICK_FIXTURE_GUI_TURN", Some("1"));
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("50000")); // for a busy machine, as worker-recovery's
    let effect = remote(&worker, &fixture, "org.kick.test.effect", 48000.0, FRAMES, false);
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    let effect = effect?;
    let (stop, restarting) = (AtomicBool::new(false), AtomicBool::new(false));
    let (level, silent, blocks) = (AtomicU32::new(0f32.to_bits()), AtomicI32::new(0), AtomicI32::new(0));
    let level_now = || f32::from_bits(level.load(SeqCst));
    let until = |done: &dyn Fn() -> bool| {
        for _ in 0..5000 {
            if done() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        done()
    };
    let result = std::thread::scope(|scope| -> Res {
        scope.spawn(|| {
            let input = vec![vec![1f32; FRAMES as usize]; 2];
            let mut out = vec![vec![0f32; FRAMES as usize]; 2];
            let mut next = Instant::now();
            while !stop.load(SeqCst) {
                let ok = run(&effect, &input, &mut out, FRAMES, &[], None);
                level.store(out[0][FRAMES as usize - 1].to_bits(), SeqCst);
                blocks.fetch_add(1, SeqCst);
                if !restarting.load(SeqCst) && (!ok || out[0][0] <= 0.0 || out[0][FRAMES as usize - 1] <= 0.0) {
                    silent.fetch_add(1, SeqCst);
                }
                next += Duration::from_micros(2667);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        let body = || -> Res {
            assert!(until(&|| level_now() == 0.5), "it plays at its own level before its window opens");
            silent.store(0, SeqCst); // the first blocks, before the worker's first answer
            effect.show_window(true, "KICK effect").map_err(|f| f.message)?;
            assert!(until(&|| level_now() > 0.55), "turned up in its window, it plays louder: {}", level_now());
            assert!(until(&|| effect.parameter_value(7) > 0.55), "and the engine reads the edited value");
            effect.show_window(false, "").map_err(|f| f.message)?;
            std::thread::sleep(Duration::from_millis(50));
            let (closed, then) = (level_now(), blocks.load(SeqCst));
            assert!(until(&|| blocks.load(SeqCst) > then + 20) && level_now() == closed, "closed, it plays on as it was left");
            effect.service(); // the engine learns the value: a restart restores it
            effect.show_window(true, "KICK effect").map_err(|f| f.message)?;
            assert_eq!(silent.load(SeqCst), 0, "no block was silent while its window opened, edited and closed: {} of {}", silent.load(SeqCst), blocks.load(SeqCst));
            restarting.store(true, SeqCst);
            let pid = effect.worker().ok_or("a worker")?.worker_pid();
            // SAFETY: the pid of a worker process of ours.
            assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) }, 0, "its worker killed");
            assert!(until(&|| effect.statistics().restarts == 1 && level_now() > 0.0), "its worker restarted: {}", effect.worker().map(|w| w.failure()).unwrap_or_default());
            std::thread::sleep(Duration::from_millis(50)); // past the fade-in
            restarting.store(false, SeqCst);
            let back = level_now();
            assert!(until(&|| level_now() > back + 0.05), "its window is back, still turning it up: {back} to {}", level_now());
            assert_eq!(silent.load(SeqCst), 0, "and no block silent since");
            Ok(())
        };
        let r = body();
        stop.store(true, SeqCst);
        r
    });
    fixture_env("KICK_FIXTURE_GUI_TURN", None);
    result
}

/// CLAP render: an offline render tells the plugin CLAP_RENDER_OFFLINE, in the engine and through a worker; a realtime one, or a plugin
/// that must run in real time, CLAP_RENDER_REALTIME.
#[test]
fn the_render_mode_reaches_the_plugin() -> Res {
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("worker-host-render")?;
    place("", 0);
    let log = home.0.join("render-mode");
    fixture_env("KICK_FIXTURE_RENDER_LOG", log.to_str());
    fixture_env("OSCAIRN_PLUGIN_WRITES", home.0.to_str());
    let told = |in_worker: bool, offline: bool| -> Res<String> {
        let _ = std::fs::remove_file(&log);
        let _plugin = if in_worker { remote(&worker, &fixture, "org.kick.test.effect", 48000.0, 64, offline)? } else { local(&fixture, "org.kick.test.effect", 48000.0, 64, offline)? };
        Ok(std::fs::read_to_string(&log).unwrap_or_default())
    };
    assert_eq!(told(false, true)?, "offline\n", "offline in the engine");
    assert_eq!(told(false, false)?, "realtime\n", "realtime in the engine");
    assert_eq!(told(true, true)?, "offline\n", "offline in a worker");
    assert_eq!(told(true, false)?, "realtime\n", "realtime in a worker");
    fixture_env("KICK_FIXTURE_HARD_REALTIME", Some("1"));
    let hard = told(false, true)?;
    fixture_env("KICK_FIXTURE_HARD_REALTIME", None);
    fixture_env("KICK_FIXTURE_RENDER_LOG", None);
    assert_eq!(hard, "realtime\n", "a plugin that must run in real time stays realtime");
    Ok(())
}

/// oscairn.assets draft 2's library_root answers a plugin in a worker as it answers one in the engine, through the engine's store: an
/// installed library's folder, false for a missing one and for one older than the version asked for. The fixture's state asks it and
/// saves the answer.
#[test]
fn library_root_answers_a_plugin_in_a_worker_as_in_the_engine() -> Res {
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("library-root")?;
    std::env::set_var("OSCAIRN_DATA_HOME", home.0.join("data")); // the folder the recorded transcripts name
    place("", 0);
    oscairn_engine_core::set_answer(oscairn_control::asset_store::answer);
    // An installed library: its folder under AssetLibraries, one folder a version (the data folder's layout).
    let installed = home.0.join("data/AssetLibraries/org.kick.test.factory/1.2");
    std::fs::create_dir_all(&installed).map_err(|e| e.to_string())?;
    let installed = installed.to_string_lossy().into_owned();
    let answer = |host: &Plugin, library: &str, min_version: &str| -> Res<String> {
        let state = home.0.join("state");
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).map_err(|e| e.to_string())?;
        std::fs::write(state.join("plugin.id"), "org.kick.test.midi").map_err(|e| e.to_string())?;
        let mut bytes = 0.5f64.to_ne_bytes().to_vec();
        bytes.push(2);
        bytes.extend_from_slice(library.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(min_version.as_bytes());
        std::fs::write(state.join("state.clap"), bytes).map_err(|e| e.to_string())?;
        host.load_state(state.to_str().unwrap()).map_err(|f| f.message)?;
        let _ = std::fs::remove_dir_all(&state);
        host.save_state(state.to_str().unwrap()).map_err(|f| f.message)?;
        let saved = std::fs::read(state.join("state.clap")).map_err(|e| e.to_string())?;
        let first = saved.iter().skip(9).position(|b| *b == 0).map(|p| p + 9);
        let second = first.and_then(|f| saved.iter().skip(f + 1).position(|b| *b == 0).map(|p| p + f + 1));
        Ok(second.map_or("(no answer)".to_owned(), |s| String::from_utf8_lossy(&saved[s + 1..]).into_owned()))
    };
    let (in_engine, in_worker) = (local(&fixture, "org.kick.test.midi", 48000.0, 64, true)?, remote(&worker, &fixture, "org.kick.test.midi", 48000.0, 64, true)?);
    in_engine.set_assets(Some(oscairn_control::asset_store::TABLE.0));
    in_worker.set_assets(Some(oscairn_control::asset_store::TABLE.0));
    for (library, min_version, expected) in [
        ("org.kick.test.factory", "1.0", installed.as_str()),
        ("org.kick.test.factory", "", installed.as_str()),
        ("org.kick.test.missing", "", ""),
        ("org.kick.test.factory", "2.0", ""),
    ] {
        let (a, b) = (answer(&in_engine, library, min_version)?, answer(&in_worker, library, min_version)?);
        assert_eq!(a, expected, "library_root in the engine for {library} {min_version}");
        assert_eq!(b, a, "library_root in a worker for {library} {min_version}, in the engine: {a}");
    }
    Ok(())
}
