// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn.ui-channel/draft-1 (RFC 0048 step 4) on the fixture, in this process and in a worker: the channels a host takes
//! of a hostile list, nothing taken while no UI reads, a flooded latest channel giving its newest once, a flooded queue
//! dropping and counting, a message to the plugin round-tripping through process(), hostile messages each way refused and
//! counted, the audio going on while a UI reads as fast as it can, and an incomplete table refused. Its own test binary: the
//! environment and the placement policy are the process's.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{ask, fixtures, forbid_allocation, param_event, place, session, Direct, Home, Res};
use oscairn_control::JsonRpc;
use oscairn_clap_host::ui_channel::ChannelStatus;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::time::{Duration, Instant};

const FRAMES: usize = 64;

/// One block. `strict`: the plugin's process is held to allocating and freeing nothing (in this process; the Vec-making
/// helper allocates, so it is not used).
#[allow(unsafe_code)] // the plugin's process, on this one thread
fn render_held(p: &Direct, mode: Option<f64>, strict: bool) -> bool {
    let mut l = vec![0f32; FRAMES];
    let mut r = vec![0f32; FRAMES];
    let outs = [l.as_mut_ptr(), r.as_mut_ptr()];
    let events = mode.map(|m| vec![param_event(9, m, 0)]).unwrap_or_default();
    // SAFETY: this thread is the plugin's one audio thread; each channel is FRAMES long; the events outlive the call.
    let block = || unsafe { p.0.process([].as_ptr(), 0, outs.as_ptr(), 2, FRAMES as u32, events.as_ptr(), events.len() as u32, std::ptr::null()) };
    if strict {
        forbid_allocation(block)
    } else {
        block()
    }
}
fn render(p: &Direct, mode: Option<f64>) {
    assert!(render_held(p, mode, false), "process refused the block");
}
fn channel(p: &Direct, name: &str) -> ChannelStatus {
    p.0.ui_channels().into_iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no channel {name}"))
}
fn floats(m: &[u8]) -> Vec<f32> {
    m.chunks_exact(4).map(|b| f32::from_ne_bytes(b.try_into().unwrap())).collect()
}
/// What the UI is given now; a worker late to answer gives nothing, so it is asked again for a bounded time.
fn read(p: &Direct, name: &str) -> Vec<Vec<u8>> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some((_, messages)) = p.0.ui_read(name) {
            return messages;
        }
        assert!(Instant::now() < end, "{name} never answered");
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn wait(mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    done()
}

fn exercise(label: &str, fixture: &str, worker: bool) -> Res {
    let p = Direct::load(fixture, "org.kick.test.stepped", 44100.0, FRAMES as u32)?;
    let without = Direct::load(fixture, "org.kick.test.synth", 44100.0, FRAMES as u32)?;
    assert!(without.0.ui_channels().is_empty() && without.0.ui_read("level").is_none(), "{label}: a plugin without the extension has none");

    // Of the fixture's endless list, the three it may have; every one past the limits is left out.
    let names: Vec<String> = p.0.ui_channels().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["level", "notes", "select"], "{label}: channels");
    let level = channel(&p, "level");
    assert!(level.to_ui && !level.queue && level.floats && level.max_size == 8 && level.max_rate == 30, "{label}: {level:?}");
    let select = channel(&p, "select");
    assert!(!select.to_ui && select.queue && select.floats, "{label}: {select:?}");
    for name in ["taken", "huge", "", "still", "select", "none"] {
        assert!(p.0.ui_read(name).is_none(), "{label}: no channel '{name}' to read");
    }

    // Nobody reads yet: every block's writes are taken by nobody and counted as nothing.
    for _ in 0..8 {
        render(&p, None);
    }
    assert_eq!(channel(&p, "level").written, 0, "{label}: a closed channel takes nothing");
    read(&p, "level");
    read(&p, "notes");

    // Open, and flooded: every block writes both. The latest channel gives its newest frame once; the queue keeps 16 in order
    // and drops the rest, counted. In this process the audio thread allocates nothing for it.
    for _ in 0..40 {
        assert!(render_held(&p, None, !worker), "process refused the block");
    }
    std::thread::sleep(Duration::from_millis(40)); // past a thirtieth of a second
    let newest = |p: &Direct| -> Vec<Vec<u8>> { read(p, "level") };
    let frames = newest(&p);
    assert_eq!(frames.len(), 1, "{label}: one frame of forty");
    let first = floats(&frames[0]);
    assert_eq!(first.len(), 2, "{label}: {first:?}");
    assert!(newest(&p).is_empty(), "{label}: the same frame is not given again");
    let notes = read(&p, "notes");
    assert_eq!(notes.len(), 16, "{label}: a full queue at once");
    let counts: Vec<u32> = notes.iter().map(|m| u32::from_ne_bytes(m[..].try_into().unwrap())).collect();
    assert!(counts.windows(2).all(|w| w[1] == w[0] + 1), "{label}: in order: {counts:?}");
    assert_eq!(*counts.last().unwrap() as f32 + 24.0, first[0], "{label}: the newest frame is the last block's, the queue the first 16");
    let n = channel(&p, "notes");
    assert_eq!((n.written, n.dropped, n.delivered), (16, 24, 16), "{label}: notes {n:?}");
    let l = channel(&p, "level");
    assert_eq!((l.written, l.dropped, l.delivered), (40, 0, 1), "{label}: level {l:?}");

    // A message to the plugin: checked, then received on its main thread, then heard in process() and written back.
    p.0.ui_send("select", &0.25f32.to_ne_bytes()).map_err(|e| format!("{label}: {e}"))?;
    render(&p, None);
    assert!(wait(|| newest(&p).first().is_some_and(|m| floats(m)[1] == 0.25)), "{label}: the plugin heard the UI");
    for (name, data, why) in [
        ("none", 1f32.to_ne_bytes().to_vec(), "No such channel"),
        ("level", 1f32.to_ne_bytes().to_vec(), "No such channel"),
        ("select", [1f32, 2.0].iter().flat_map(|f| f.to_ne_bytes()).collect(), "longer"),
        ("select", f32::NAN.to_ne_bytes().to_vec(), "not finite"),
        ("select", vec![0, 0, 0], "not finite"),
    ] {
        let e = p.0.ui_send(name, &data).expect_err(label);
        assert!(e.contains(why), "{label}: {name} {data:?}: {e}");
    }
    let mut sent = 1;
    while p.0.ui_send("select", &0.5f32.to_ne_bytes()).is_ok() {
        sent += 1;
        assert!(sent <= 11, "{label}: no more than its rate's burst");
    }
    assert!(channel(&p, "select").dropped >= 4, "{label}: refusals are counted");

    // Hostile writes from process() (mode 3): not finite, too long, no such channel, one to the plugin, a null message.
    render(&p, Some(3.0)); // the mode is heard after this block's writes
    let before = channel(&p, "level").dropped;
    render(&p, None);
    render(&p, None);
    let after = channel(&p, "level").dropped;
    assert_eq!(after - before, 4, "{label}: two refusals a block on level are counted");
    render(&p, Some(0.0));

    // A UI reading as fast as it can while the plugin floods and the audio runs: the audio goes on, a worker misses no block
    // for it (RFC 0048 step 4's gate; where timings are only roughly held, a CI runner, not asserted), the reads stay within
    // the rate.
    let missed = || p.0.worker().map(|w| w.worker_statistics()).map_or(0, |s| s.lateBlocks + s.silentBlocks);
    let missed_before = missed();
    let (stop, blocks, refused) = (AtomicBool::new(false), AtomicU32::new(0), AtomicU32::new(0));
    let delivered = channel(&p, "level").delivered;
    let took = std::thread::scope(|scope| -> Res<f64> {
        let audio = scope.spawn(|| {
            while !stop.load(Acquire) {
                if !render_held(&p, None, false) {
                    refused.fetch_add(1, Relaxed);
                }
                blocks.fetch_add(1, Release);
                std::thread::sleep(Duration::from_micros(500));
            }
        });
        let from = Instant::now();
        while from.elapsed() < Duration::from_millis(300) {
            let _ = p.0.ui_read("level");
            let _ = p.0.ui_read("notes");
        }
        stop.store(true, Release);
        audio.join().map_err(|_| "the audio thread panicked")?;
        Ok(from.elapsed().as_secs_f64())
    })?;
    if !common::relaxed() {
        let refused = refused.load(Relaxed);
        assert_eq!((missed() - missed_before, refused), (0, 0), "{label}: no block late, silent or refused while the UI read");
    }
    let given = channel(&p, "level").delivered - delivered;
    assert!(blocks.load(Acquire) > 50, "{label}: the audio went on: {} blocks", blocks.load(Acquire));
    assert!(given >= 1 && given as f64 <= took * 30.0 + 2.0, "{label}: {given} frames in {took} s");
    assert!(channel(&p, "notes").dropped > 24, "{label}: the flood's drops are counted");
    Ok(())
}

#[test]
fn channels_flood_without_stopping_the_audio_drop_and_count_and_refuse_what_is_hostile() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    for (label, worker, hosts) in common::placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        exercise(label, &fixture, !worker.is_empty())?;
    }
    place("", 0);
    #[cfg(not(windows))]
    {
        std::env::set_var("KICK_FIXTURE_UI_INCOMPLETE", "1");
        let refused = Direct::load(&fixture, "org.kick.test.stepped", 44100.0, FRAMES as u32).err();
        std::env::remove_var("KICK_FIXTURE_UI_INCOMPLETE");
        assert!(refused.is_some_and(|m| m.contains("Incomplete ui-channel interface")), "a channel to the plugin without receive is refused");
    }
    Ok(())
}

/// The control protocol's side in a session: ui.channels lists, ui.read opens and reads while the whole graph renders
/// allocating nothing, ui.send reaches the plugin, hostile requests are refused, and session.status counts the drops.
#[test]
fn the_control_protocol_lists_reads_and_sends_and_session_status_counts_drops() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("ui-channel")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let a = s.add("a", &fixture, "org.kick.test.stepped")?;
    s.connect_audio(a, oscairn_control::session::GRAPH_OUTPUT)?;
    s.commit()?;
    let mut rpc = JsonRpc::new();
    let mut call = |s: &mut common::Rig, method: &str, params: String| ask(&mut rpc, s, method, &params);
    let render = |s: &mut common::Rig| {
        let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
        assert!(forbid_allocation(|| s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, &[], &[], &[])), "render");
    };

    let list = call(&mut s, "ui.channels", format!(r#"{{"node":{a}}}"#));
    assert!(
        list.contains(r#"{"name":"level","direction":"toUi","kind":"latest","type":"floats","maxSize":8,"maxRate":30,"#)
            && list.contains(r#""name":"notes","direction":"toUi","kind":"queue","type":"bytes""#)
            && list.contains(r#""name":"select","direction":"toPlugin","kind":"queue","type":"floats""#)
            && !list.contains("taken"),
        "{list}"
    );
    let opened = call(&mut s, "ui.read", format!(r#"{{"node":{a},"channels":["level","notes","none"]}}"#));
    assert!(opened.contains(r#""result":{"channels":[{"name":"level","messages":[]},{"name":"notes","messages":[]}]}"#), "{opened}");
    for _ in 0..20 {
        render(&mut s);
    }
    std::thread::sleep(Duration::from_millis(40));
    let read = call(&mut s, "ui.read", format!(r#"{{"node":{a},"channels":["level"]}}"#));
    assert!(read.contains(r#"{"name":"level","messages":[["#) && read.contains(",0]]}"), "the newest frame, as numbers: {read}");

    let sent = call(&mut s, "ui.send", format!(r#"{{"node":{a},"channel":"select","floats":[0.5]}}"#));
    assert!(sent.contains(r#""accepted":true"#), "{sent}");
    render(&mut s);
    std::thread::sleep(Duration::from_millis(40));
    let read = call(&mut s, "ui.read", format!(r#"{{"node":{a},"channels":["level"]}}"#));
    assert!(read.contains(",0.5]]}"), "the plugin heard it: {read}");

    for (method, params, why) in [
        ("ui.read", format!(r#"{{"node":{a},"channels":["level","level"]}}"#), "Duplicate channel"),
        ("ui.read", format!(r#"{{"node":{a},"channels":[]}}"#), "Array size"),
        ("ui.read", format!(r#"{{"node":{a},"channels":[1]}}"#), "Expected a string"),
        ("ui.send", format!(r#"{{"node":{a},"channel":"select","floats":[1e39]}}"#), "not finite"),
        ("ui.send", format!(r#"{{"node":{a},"channel":"select","floats":[1,2]}}"#), "longer"),
        ("ui.send", format!(r#"{{"node":{a},"channel":"select","bytes":[256]}}"#), "Integer outside"),
        ("ui.send", format!(r#"{{"node":{a},"channel":"select"}}"#), "Expected floats or bytes"),
        ("ui.send", format!(r#"{{"node":{a},"channel":"level","floats":[1]}}"#), "No such channel"),
        ("ui.send", format!(r#"{{"node":{a},"channel":"select","floats":[1],"bytes":[1]}}"#), "Expected floats or bytes"),
        ("ui.channels", r#"{"node":999}"#.to_owned(), "node"),
    ] {
        let reply = call(&mut s, method, params.clone());
        assert!(reply.contains(r#""error""#) && reply.contains(why), "{method} {params}: {reply}");
    }

    let status = call(&mut s, "session.status", "{}".into());
    assert!(
        status.contains(&format!(r#""uiChannels":[{{"node":{a},"plugin":"a","name":"level","#)) && status.contains(r#""name":"notes","direction":"toUi","kind":"queue","type":"bytes","maxSize":4,"maxRate":60,"written":16,"dropped":5,"#),
        "the queue's drops are counted: {status}"
    );
    Ok(())
}
