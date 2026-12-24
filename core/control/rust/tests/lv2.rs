// SPDX-License-Identifier: AGPL-3.0-or-later
//! LV2 plugins in the Rust Session while a second thread plays (#807): parameters, states, properties and a save from the
//! control thread reach a plugin whose blocks are being rendered; no block plays half a state, and the audio thread
//! allocates nothing. What needs no second thread is in transcripts/lv2/lv2_plugins.txt, compared with the C++ Session.
#![cfg(feature = "lv2")]
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::Session;
use oscairn_engine_core::graph::Connection;
use oscairn_engine_core::lv2::{Lv2Plugin, PropertyValue};
use oscairn_engine_core::Event;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, Instant};

/// What the audio thread last played, and what it met.
#[derive(Default)]
struct Heard {
    level: AtomicU32, // the last block's last sample, as bits
    blocks: AtomicU64,
    refused: AtomicU64,   // process answered false
    unexpected: AtomicU32, // a sample at none of `allowed`'s levels, as bits; 0: none
    stop: AtomicBool,
}
impl Heard {
    fn level(&self) -> f32 {
        f32::from_bits(self.level.load(SeqCst))
    }
    /// Ticks the control thread until `done`, for ten seconds at most.
    fn until(&self, s: &mut Session, what: &str, mut done: impl FnMut(&Session, f32) -> bool) -> Res {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            s.service()?;
            if done(s, self.level()) {
                return Ok(());
            }
            if Instant::now() > end {
                return Err(format!("{what}: not in ten seconds, last heard {}", self.level()));
            }
            std::thread::yield_now();
        }
    }
}
/// Stops the audio thread however `play`'s work ends.
struct Stop<'a>(&'a AtomicBool);
impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
    }
}
/// `work` on this thread while another plays the Session block after block. Every sample is silence or one of `allowed`
/// (empty: anything), no block is refused, and none allocates.
fn play(rig: &mut Rig, allowed: &[f32], work: impl FnOnce(&mut Session, &Heard) -> Res) -> Res {
    let (heard, before) = (Heard::default(), ALLOCATIONS.load(SeqCst));
    let Rig { audio, s } = rig;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
            while !heard.stop.load(SeqCst) {
                COUNTING.with(|c| c.set(true));
                let ok = audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32);
                COUNTING.with(|c| c.set(false));
                heard.refused.fetch_add(u64::from(!ok), SeqCst);
                if !allowed.is_empty() {
                    if let Some(odd) = l.iter().find(|v| **v != 0.0 && !allowed.contains(v)) {
                        heard.unexpected.store(odd.to_bits(), SeqCst);
                    }
                }
                heard.level.store(l.last().copied().unwrap_or_default().to_bits(), SeqCst);
                heard.blocks.fetch_add(1, SeqCst);
            }
        });
        let _stop = Stop(&heard.stop);
        heard.until(s, "the first block", |_, _| heard.blocks.load(SeqCst) > 0)?;
        work(s, &heard)
    })?;
    assert_eq!(heard.refused.load(SeqCst), 0, "every block is played");
    assert_eq!(f32::from_bits(heard.unexpected.load(SeqCst)), 0.0, "every sample is one state's, of {allowed:?}");
    assert_eq!(ALLOCATIONS.load(SeqCst), before, "the audio thread allocates and frees nothing");
    Ok(())
}
fn lv2(s: &Session, node: u32) -> Res<&Lv2Plugin> {
    s.lv2(node).ok_or_else(|| "no LV2 plugin".into())
}
/// A Session with one plugin of the bundle between its notes and its output.
fn alone(bundle: &str, id: &str) -> Res<(Rig, u32)> {
    let mut s = session(FRAMES)?;
    let n = s.add("lv2", bundle, id)?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    Ok((s, n))
}

#[test]
fn parameters_and_states_reach_a_plugin_that_plays() -> Res {
    let Some([bundle]) = fixtures(["OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let home = Home::new("lv2-states")?;
    place("", 0);
    let (mut rig, n) = alone(&bundle, "urn:oscairn:test:state")?;

    // A held note sounds at the gain times the state's value (1): each set is heard, the last one stays.
    play(&mut rig, &[], |s, heard| {
        s.note(true, 60, 1.0, 0)?;
        for i in 0..1000 {
            let gain = f64::from(i % 100 + 1) / 128.0;
            heard.until(s, "a set is taken", |s, _| lv2(s, n).is_ok_and(|h| h.set_parameter(0, gain)))?;
            if i % 100 == 99 {
                heard.until(s, "the gain set last", |s, level| f64::from(level) == gain && s.parameter(n, 0) == Ok(gain))?;
            }
        }
        // Saved at once, the set still in the queue or not: the state has it.
        for i in 1..=50 {
            let (gain, saved) = (f64::from(i) / 64.0, home.path(&format!("saved-{i}")));
            assert!(lv2(s, n)?.set_parameter(0, gain), "set {i}");
            lv2(s, n)?.save_snapshot(&saved).map_err(|f| f.message)?;
            let other = Lv2Plugin::load(&bundle, "urn:oscairn:test:state", 48000.0, FRAMES as u32, false).map_err(|f| f.message)?;
            other.load_snapshot(&saved).map_err(|f| f.message)?;
            assert_eq!(other.parameter_value(0), gain, "the state saved after set {i}");
        }
        Ok(())
    })?;

    // Two states, each a gain and a value of its own: gain 0.75 times 2 from the preset, 0.25 times 1.75 from the file one.
    // The file is a sound asset: the state names it in the data folder's store, and a load reads it from there.
    rig.use_own_assets();
    let (loud, quiet) = (home.path("loud"), home.path("quiet"));
    let host = lv2(&rig.s, n)?;
    host.load_preset("urn:oscairn:test:preset").and_then(|()| host.save_snapshot(&loud)).map_err(|f| f.message)?;
    host.load_preset("urn:oscairn:test:file-preset").map_err(|f| f.message)?;
    assert!(host.set_parameter(0, 0.25), "the quiet state's gain");
    host.save_snapshot(&quiet).map_err(|f| f.message)?;
    assert_eq!(host.asset_dependencies().map_err(|f| f.message)?.len(), 1, "the file is an asset of the store");
    blocks(&mut rig, FRAMES, 2)?; // the state's load lets the held note go
    play(&mut rig, &[1.5, 0.4375], |s, heard| {
        for i in 0..500 {
            let (state, level) = if i % 2 == 0 { (&loud, 1.5) } else { (&quiet, 0.4375) };
            lv2(s, n)?.load_snapshot(state).map_err(|f| f.message)?;
            heard.until(s, "the state's load ends the notes", |_, now| now == 0.0)?;
            s.note(true, 60, 1.0, 0)?;
            heard.until(s, "the state loaded sounds", |_, now| now == level)?;
        }
        Ok(())
    })?;
    assert_eq!(lv2(&rig.s, n)?.statistics().process_errors, 0);
    Ok(())
}

#[test]
fn properties_and_worker_requests_cross_between_the_threads() -> Res {
    let Some([bundle]) = fixtures(["OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let _home = Home::new("lv2-properties")?;
    place("", 0);
    let (mut rig, n) = alone(&bundle, "urn:oscairn:test:patch")?;
    play(&mut rig, &[], |s, heard| {
        for i in 0..500 {
            let v = i as f32 / 8.0;
            assert!(s.set_property(n, "urn:oscairn:test:value", &PropertyValue::Float(v)), "property {i} is sent");
            let said = |s: &Session| lv2(s, n).ok().and_then(|h| h.property_value("urn:oscairn:test:value"));
            heard.until(s, "the plugin confirms the property", |s, _| matches!(said(s), Some(PropertyValue::Float(x)) if x == v))?;
        }
        Ok(())
    })?;
    assert_eq!(lv2(&rig.s, n)?.statistics().process_errors, 0);

    // A note makes the plugin ask its worker thread for 2, which the response multiplies the gain (0.5) by.
    let (mut rig, n) = alone(&bundle, "urn:oscairn:test:worker")?;
    play(&mut rig, &[0.5, 1.0], |s, heard| {
        s.note(true, 60, 1.0, 0)?;
        heard.until(s, "the worker's answer sounds", |_, level| level == 1.0)
    })?;
    assert_eq!(lv2(&rig.s, n)?.statistics().process_errors, 0);
    Ok(())
}

#[test]
fn a_performance_saved_while_it_plays_opens_again() -> Res {
    let Some([bundle]) = fixtures(["OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let home = Home::new("lv2-performance")?;
    place("", 0);
    let [bundle] = common::bundle(&home, [bundle])?;
    let saved = home.path("saved");
    let mut rig = session(FRAMES)?;
    let keys = rig.add("keys", &bundle, "urn:oscairn:test:instrument")?;
    let wide = rig.add("wide", &bundle, "urn:oscairn:test:stereo")?;
    let part = rig.add_part("Keys", PartInput::default(), None)?;
    rig.insert_into_part(part, 0, keys, ChainPlace::default())?;
    rig.insert_into_part(part, 1, wide, ChainPlace::default())?;
    rig.commit()?;
    let mut level = 0.0;
    play(&mut rig, &[], |s, heard| {
        s.set_parameter(keys, 0, 1.25)?;
        s.note(true, 60, 1.0, 0)?;
        heard.until(s, "the part sounds", |s, now| now != 0.0 && lv2(s, keys).is_ok_and(|h| h.parameter_value(0) == 1.25))?;
        // The same level for 50 blocks: a part's ramps are over.
        let mut since = heard.blocks.load(SeqCst);
        heard.until(s, "a steady level", |_, now| {
            if now != level {
                (level, since) = (now, heard.blocks.load(SeqCst));
            }
            heard.blocks.load(SeqCst) > since + 50
        })?;
        s.save_performance(&saved)
    })?;
    assert!(level > 0.0, "the instrument is heard through the effect");

    let mut rig = session(FRAMES)?;
    play(&mut rig, &[], |s, heard| {
        s.load_performance(&saved, false)?;
        let (keys, wide) = (node(s, "keys")?, node(s, "wide")?);
        assert_eq!((lv2(s, keys)?.descriptor(|d| d.id.clone()).to_bytes(), lv2(s, wide)?.offline()), (&b"urn:oscairn:test:instrument"[..], false));
        assert_eq!(s.parameter(keys, 0)?, 1.25, "the gain saved");
        s.note(true, 60, 1.0, 0)?;
        heard.until(s, "the Performance opened sounds as it was saved", |_, now| now == level)
    })?;
    assert_eq!(failures(&rig.s), "");
    Ok(())
}

/// A plugin without LV2 state saves its parameters: the ones set last, no block having played them yet (#839).
#[test]
fn a_save_takes_in_the_sets_no_block_has_played() -> Res {
    let Some([bundle]) = fixtures(["OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let home = Home::new("lv2-queued")?;
    place("", 0);
    let (mut rig, n) = alone(&bundle, "urn:oscairn:test:synth")?;
    assert!(!lv2(&rig.s, n)?.supports_state(), "the plugin has no LV2 state");
    let save = |s: &Session| -> Res<String> {
        let saved = home.path("saved");
        lv2(s, n)?.save_snapshot(&saved).map_err(|f| f.message)?;
        let text = std::fs::read_to_string(std::path::Path::new(&saved).join("snapshot"));
        std::fs::remove_dir_all(&saved).map_err(|e| e.to_string())?; // a save replaces none
        text.map_err(|e| e.to_string())
    };
    // No block at all: each parameter's last set, held to its range and steps as a block would take it.
    assert_eq!(save(&rig.s)?, "parameters 1\n0 0.5\n8 0\n");
    let set = |s: &Session, id: u32, value: f64| -> Res<bool> { Ok(lv2(s, n)?.set_parameter(id, value)) };
    assert!(set(&rig.s, 0, 0.75)? && set(&rig.s, 0, 9.0)? && set(&rig.s, 8, 2.7)?);
    assert_eq!(save(&rig.s)?, "parameters 1\n0 2\n8 2\n");
    assert!(set(&rig.s, 8, 0.0)? && set(&rig.s, 0, 0.25)?);
    assert_eq!(save(&rig.s)?, "parameters 1\n0 0.25\n8 0\n");
    let performance = home.path("performance");
    rig.s.save_performance(&performance)?;
    let mut opened = session(FRAMES)?;
    opened.s.load_performance(&performance, false)?;
    let again = node(&opened.s, "lv2")?;
    blocks(&mut opened, FRAMES, 2)?;
    assert_eq!(opened.s.parameter(again, 0)?, 0.25, "the Performance opens with the gain set last");

    // While it plays, each save has the set just made, whether a block is taking it or not, and silences no block.
    play(&mut rig, &[], |s, _| {
        for i in 0..20000 {
            let gain = f64::from(i % 64 + 1) / 64.0;
            while !set(s, 0, gain)? {
                std::thread::yield_now(); // the queue is full
            }
            if i % 10 == 0 {
                assert_eq!(save(s)?, format!("parameters 1\n0 {gain}\n8 0\n"), "the save after set {i}");
            }
        }
        Ok(())
    })?;
    assert_eq!(lv2(&rig.s, n)?.statistics().control_silences, 0, "a save silences no block");
    Ok(())
}

/// The block's events and the sound it makes: `frames` frames of what a test plays, its events at their own frame.
fn play_block(rig: &mut Rig, frames: usize, events: &[Event]) -> Res<(Vec<f32>, Vec<f32>)> {
    rig.s.service()?;
    let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
    if !rig.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32, events, &[], &[]) {
        return Err("the block is refused".into());
    }
    Ok((l, r))
}

/// host.cpp: a graph that schedules worker requests live, and a node that retires while rendering goes on, which allocates nothing.
#[test]
fn a_live_worker_graph_schedules_its_requests_and_its_node_retires_while_rendering_goes_on() -> Res {
    let Some([bundle]) = fixtures(["OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let _home = Home::new("lv2-worker-graph")?;
    place("", 0);
    let (mut rig, node) = alone(&bundle, "urn:oscairn:test:worker")?;
    let burst: Vec<Event> = (0..64).map(|_| Event::note(true, 60, 1.0, 0, 0, 0)).collect();
    play_block(&mut rig, 64, &burst)?;
    rig.s.remove(node, false)?;
    rig.s.commit()?;
    let before = ALLOCATIONS.load(SeqCst);
    COUNTING.with(|c| c.set(true));
    let played = rig.audio.process(&[[0f32; 64].as_mut_ptr(), [0f32; 64].as_mut_ptr()], 64);
    COUNTING.with(|c| c.set(false));
    assert!(played, "rendering goes on after the node is removed");
    assert_eq!(ALLOCATIONS.load(SeqCst), before, "the audio thread allocates nothing while the node retires");
    rig.s.service()?;
    assert!(rig.s.lv2(node).is_none(), "the node is gone");
    Ok(())
}

/// host.cpp: an offline graph with a worker renders the same at block sizes 37 and 512.
#[test]
fn an_offline_worker_graph_renders_the_same_at_any_block_size() -> Res {
    let Some([bundle]) = fixtures(["OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let _home = Home::new("lv2-offline-blocks")?;
    place("", 0);
    let mut reference: Vec<f32> = Vec::new();
    for block in [37usize, 512] {
        let mut s = session(block)?;
        s.set_offline(true)?;
        let n = s.add("lv2", &bundle, "urn:oscairn:test:worker")?;
        s.connect_notes(GRAPH_INPUT, n)?;
        s.connect_audio(n, GRAPH_OUTPUT)?;
        s.commit()?;
        let mut result = Vec::new();
        for offset in (0..2048usize).step_by(block) {
            let frames = block.min(2048 - offset);
            let at = (100 >= offset && 100 < offset + frames).then(|| Event::note(true, 60, 1.0, (100 - offset) as u32, 0, 0));
            let (l, _) = play_block(&mut s, frames, at.as_slice())?;
            result.extend(l);
        }
        assert!(result.iter().any(|v| *v != 0.0), "the worker's answer is heard at block {block}");
        if reference.is_empty() {
            reference = result;
        } else {
            assert!(reference == result, "the offline worker graph is independent of block size");
        }
    }
    Ok(())
}

/// host.cpp: a CLAP Step Sequencer's lock, mapped to an LV2 plugin's gain, lands on its exact sample over a second of blocks of 37 and 512.
#[test]
fn a_step_sequencers_lock_reaches_an_lv2_gain_on_the_exact_sample() -> Res {
    let Some([bundle, sequencer]) = fixtures(["OSCAIRN_TEST_LV2", "OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    let _home = Home::new("lv2-lock")?;
    place("", 0);
    const LOCKS: [f32; 16] = [0.8, 0.2, 0.5, 0.35, 0.8, 0.2, 0.5, 0.35, 0.65, 0.15, 0.4, 0.25, 0.65, 0.15, 0.4, 0.25];
    for block in [37usize, 512] {
        let mut s = session(block)?;
        let (seq, target) = (s.add("seq", &sequencer, "")?, s.add("lv2", &bundle, "urn:oscairn:test:synth")?);
        s.connect_notes(seq, target)?;
        s.connect_audio(target, GRAPH_OUTPUT)?;
        s.map_parameter(seq, 0, target, 0)?;
        s.commit()?;
        s.set_playing(true);
        for offset in (0..48000usize).step_by(block) {
            let (l, r) = play_block(&mut s, block, &[])?;
            for (i, (left, right)) in l.iter().zip(&r).enumerate() {
                let sample = offset + i;
                let lock = LOCKS.iter().cycle().nth(sample / 6000).copied().unwrap_or_default();
                let expected = if sample % 6000 < 3000 { 2.0 * lock } else { 0.0 };
                assert_eq!(*left, expected, "block {block}: the lock on sample {sample}");
                assert_eq!(left, right, "a mono LV2 plugin is centered");
            }
        }
    }
    Ok(())
}

/// host.cpp: a CLAP synth into an LV2 effect is exactly the synth at the effect's gain, and the LV2 plugin's MIDI output plays a CLAP synth.
#[test]
fn clap_and_lv2_plugins_play_through_each_other_exactly() -> Res {
    let Some([bundle, synth]) = fixtures(["OSCAIRN_TEST_LV2", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("lv2-mixed")?;
    place("", 0);
    let mut direct = session(64)?;
    let a = direct.add("synth", &synth, "")?;
    direct.connect_notes(GRAPH_INPUT, a)?;
    direct.connect_audio(a, GRAPH_OUTPUT)?;
    direct.commit()?;
    let mut mixed = session(64)?;
    let (b, effect) = (mixed.add("synth", &synth, "")?, mixed.add("fx", &bundle, "urn:oscairn:test:effect")?);
    mixed.connect_notes(GRAPH_INPUT, b)?;
    // The synth's left channel into the effect's one, whole: the Session folds a stereo pair into a mono input with an equal-power law.
    mixed.connect_route(&Connection { from: (b, 0, 0), to: (effect, 1, 0), channels: 1, gain: 1.0, live: [0; 4] })?;
    mixed.connect_audio(effect, GRAPH_OUTPUT)?;
    mixed.commit()?;
    assert!(mixed.set_parameter(effect, 0, 0.25)?);
    // The Session ramps a new node and a changed gain in; the C++ graph does not, so the notes come after the ramps are over.
    for _ in 0..50 {
        play_block(&mut direct, 64, &[])?;
        play_block(&mut mixed, 64, &[])?;
    }
    let note = [Event::note(true, 60, 1.0, 0, 0, 0)];
    let mut sounded = false;
    for i in 0..10 {
        let events: &[Event] = if i == 0 { &note } else { &[] };
        let (expected, _) = play_block(&mut direct, 64, events)?;
        let (actual, _) = play_block(&mut mixed, 64, events)?;
        sounded |= expected.iter().any(|v| *v != 0.0);
        for (k, (heard, direct)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(*heard, direct * 0.25, "block {i}, sample {k}: the LV2 effect processes CLAP audio exactly");
        }
    }
    assert!(sounded, "the synth sounds");

    // Atom MIDI output enters a CLAP synth in the same block, pressure too.
    let mut routed = session(512)?;
    let (router, destination) = (routed.add("router", &bundle, "urn:oscairn:test:synth")?, routed.add("synth", &synth, "")?);
    routed.connect_notes(GRAPH_INPUT, router)?;
    routed.connect_notes(router, destination)?;
    routed.connect_audio(destination, GRAPH_OUTPUT)?;
    routed.commit()?;
    let mut reference = session(512)?;
    let only = reference.add("synth", &synth, "")?;
    reference.connect_notes(GRAPH_INPUT, only)?;
    reference.connect_audio(only, GRAPH_OUTPUT)?;
    reference.commit()?;
    let messages = [Event::note(true, 60, 1.0, 5, 0, 0), Event::pressure(19, 0, 0, 60, 127), Event::note(false, 60, 0.0, 50, 0, 0)];
    let (actual, _) = play_block(&mut routed, 64, &messages)?;
    let (expected, _) = play_block(&mut reference, 64, &messages)?;
    assert!(expected.iter().any(|v| *v != 0.0), "the reference sounds");
    assert!(actual == expected, "LV2 MIDI output routes notes and pressure into CLAP");
    Ok(())
}

/// host.cpp: the JSON graph.add of an LV2 bundle by its plugin URI, then a control of the Session reaches the render.
#[test]
fn json_adds_an_lv2_bundle_by_its_uri_and_the_session_controls_it() -> Res {
    let Some([bundle]) = fixtures(["OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let home = Home::new("lv2-json")?;
    place("", 0);
    let mut rig = session(64)?;
    let mut rpc = oscairn_control::JsonRpc::new();
    let reply = ask(&mut rpc, &mut rig.s, "graph.add", &format!(r#"{{"path":"{}","pluginId":"urn:oscairn:test:synth","name":"lv2"}}"#, in_json(&bundle)));
    assert!(!reply.contains("error"), "JSON adds the LV2 bundle by URI: {reply}");
    let n = node(&rig.s, "lv2")?;
    rig.s.connect_notes(GRAPH_INPUT, n)?;
    rig.s.connect_audio(n, GRAPH_OUTPUT)?;
    rig.s.commit()?;
    assert!(rig.s.set_parameter(n, 0, 0.75)? && rig.s.note(true, 60, 1.0, 0)?, "the session controls LV2");
    let (l, _) = play_block(&mut rig, 64, &[])?;
    assert_eq!(l.first().copied(), Some(0.75), "the session's control reaches the LV2 render");
    drop(home);
    Ok(())
}
