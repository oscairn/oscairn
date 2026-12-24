// SPDX-License-Identifier: AGPL-3.0-or-later
//! performance.cpp's checks the transcripts and the other tests do not make: what a save leaves out (held notes, a failed
//! save), what a load refuses (an engine key naming no node, a symlink, an ID with none after it), what a prepared Performance
//! keeps and re-reads, and the state a save takes (input.controls, a selection and an edit not yet rendered).
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{Assignment, AssignmentKind, PartInput, WireKind, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::graph::Connection;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

const BLOCK: usize = 127;

/// What AllocationGuard.h is to the C++ tests: an allocation on a thread that has set `FORBID` is counted.
struct Guard;
static FORBIDDEN_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static FORBID: Cell<bool> = const { Cell::new(false) };
}
fn counted() {
    if FORBID.try_with(Cell::get).unwrap_or(false) {
        FORBIDDEN_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
}
#[allow(unsafe_code)] // a counting allocator wraps the system's, which it calls as given
// SAFETY: every method calls System with the layout and pointer it was given.
unsafe impl GlobalAlloc for Guard {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        counted();
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        counted();
        System.alloc_zeroed(layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        counted();
        System.realloc(ptr, layout, size)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
}
#[global_allocator]
static GUARD: Guard = Guard;

fn instrument(s: &mut Rig, synth: &str) -> Res<u32> {
    let id = s.add("synth", synth, "")?;
    s.connect_notes(GRAPH_INPUT, id)?;
    s.connect_audio(id, GRAPH_OUTPUT)?;
    s.commit()?;
    Ok(id)
}
fn text(file: &Path) -> Res<String> {
    std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))
}
/// A saved document with `from` replaced, which it must hold.
fn edit(folder: &Path, from: &str, to: &str) -> Res {
    let file = folder.join("performance.json");
    let whole = text(&file)?;
    assert!(whole.contains(from), "{} holds {from}", file.display());
    std::fs::write(&file, whole.replace(from, to)).map_err(|e| e.to_string())
}
fn copy_folder(from: &Path, to: &Path) -> Res {
    let done = std::process::Command::new("cp").arg("-R").arg(from).arg(to).status().map_err(|e| e.to_string())?;
    assert!(done.success(), "{} is copied", from.display());
    Ok(())
}
fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Notes held at a save, and the tails they leave, are not part of what is saved: a fresh Session that loads it is silent.
#[test]
fn held_notes_and_tails_are_not_resurrected() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("performance-held")?;
    place("", 0);
    let mut original = session(BLOCK)?;
    instrument(&mut original, &synth)?;
    original.note(true, 55, 1.0, 0)?;
    let (l, _) = block(&mut original, BLOCK)?;
    assert!(peak(&l) > 0.0, "the note it holds sounds");
    original.save_performance(&home.path("held"))?;
    let mut held = session(BLOCK)?;
    held.load_performance(&home.path("held"), false)?;
    let (l, r) = block(&mut held, BLOCK)?;
    assert!(l.iter().chain(&r).all(|v| *v == 0.0), "held notes and tails are not resurrected");
    Ok(())
}

/// input.controls off is saved and comes back; on is the default and is left out of the document.
#[test]
fn input_controls_round_trip() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("performance-controls")?;
    place("", 0);
    let mut a = session(BLOCK)?;
    instrument(&mut a, &synth)?;
    a.set_input_controls(false);
    a.save_performance(&home.path("controls-off"))?;
    let mut cut = session(BLOCK)?;
    cut.load_performance(&home.path("controls-off"), false)?;
    assert!(!cut.input_controls(), "input.controls off round-trips through save and load");
    cut.set_input_controls(true);
    cut.save_performance(&home.path("controls-on"))?;
    let doc = |name: &str| text(&Path::new(&home.path(name)).join("performance.json"));
    assert!(doc("controls-off")?.contains(r#""controls":false"#) && !doc("controls-on")?.contains(r#""controls":false"#), "on is left out of the document");
    let mut whole = session(BLOCK)?;
    whole.set_input_controls(false);
    whole.load_performance(&home.path("controls-on"), false)?;
    assert!(whole.input_controls(), "controls back on are the default, also over a Session that had them off");
    Ok(())
}

/// A sound selected and a parameter edited with no block rendered between are what a save takes.
#[test]
fn a_pending_selection_and_edit_are_saved() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("performance-pending")?;
    place("", 0);
    let mut original = session(BLOCK)?;
    let n = instrument(&mut original, &synth)?;
    block(&mut original, BLOCK)?;
    let c = original.prepare_sound(n, "Pending", &[(1, 0.1), (4, 2.0)], "", "", "", "", "").map_err(|f| f.message)?;
    assert!(original.select_sound(n, c, -1).map_err(|f| f.message)? && original.set_parameter(n, 1, 0.37)?, "pending edit");
    original.save_performance(&home.path("pending"))?;
    let mut pending = session(BLOCK)?;
    pending.load_performance(&home.path("pending"), false)?;
    block(&mut pending, BLOCK)?;
    let n = node(&pending, "synth")?;
    assert_eq!(pending.parameter(n, 1)?, 0.37, "the edit persisted");
    let sounds = pending.sounds(n)?;
    assert_eq!(sounds.contexts.last().map(|c| c.selected_channels), Some(65535), "the selection persisted: {sounds:?}");
    Ok(())
}

/// A plugin that fails while its state is saved publishes nothing and leaves no staging folder.
#[test]
fn a_save_that_fails_in_a_plugin_publishes_nothing() -> Res {
    let Some([kick]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("performance-save-failure")?;
    place("", 0);
    let mut failing = session(BLOCK)?;
    failing.add("good", &kick, "org.kick.test.midi")?;
    let broken = failing.add("broken", &kick, "org.kick.test.save-failure")?;
    failing.commit()?;
    failing.set_parameter(broken, 7, 0.8)?;
    assert!(failing.save_performance(&home.path("incomplete")).is_err(), "the save fails with its plugin");
    assert!(!home.0.join("incomplete").exists(), "no partial Performance is published");
    let staging: Vec<_> = std::fs::read_dir(&home.0).map_err(|e| e.to_string())?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".oscairn-state-")).collect();
    assert!(staging.is_empty(), "the failed save's staging is cleaned up: {staging:?}");
    Ok(())
}

/// An engine key naming a node that is not there and a symlink inside the folder are refused, and the open graph stays.
#[cfg(unix)]
#[test]
fn an_engine_naming_no_node_and_a_symlink_are_refused() -> Res {
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("performance-refused")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let n = s.add("synth", &synth, "")?;
    let d = s.add("delay", &delay, "")?;
    s.add_effect_context("long-echo", d)?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_audio(n, d)?;
    s.connect_audio(d, GRAPH_OUTPUT)?;
    s.commit()?;
    let file = home.0.join("original");
    s.save_performance(&path(&file))?;
    let document = text(&file.join("performance.json"))?;
    assert!(document.contains("\"engine\":"), "the shared engine is named: {document}");
    let engine = document.split("\"engine\":\"").nth(1).and_then(|r| r.split('"').next()).ok_or("no engine")?.to_owned();
    let nodes = document.matches("\"id\":\"node-").count().max(3);
    for which in 0..2 {
        let bad = home.0.join(format!("bad{which}"));
        copy_folder(&file, &bad)?;
        if which == 0 {
            edit(&bad, &format!("\"engine\":\"{engine}\""), &format!("\"engine\":\"node-{}\"", nodes + 50))?;
        } else {
            std::os::unix::fs::symlink(file.join("performance.json"), bad.join("link")).map_err(|e| e.to_string())?;
        }
        let revision = s.revision();
        let why = s.load_performance(&path(&bad), false).err().unwrap_or_default();
        let reason = if which == 0 { "missing shared engine root" } else { "invalid or oversized asset tree" };
        assert!(why.contains(reason), "bad{which} is refused for {reason}: {why}");
        assert_eq!(s.revision(), revision, "bad{which} changed nothing in the open graph");
    }
    s.load_performance(&path(&file), false)?;
    Ok(())
}

/// An ID of 4294967295 has none after it and is refused, saying so; a large one below loads and the next is its successor.
#[test]
fn top_ids_leave_one_after_them() -> Res {
    let home = Home::new("performance-ids")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let part = s.add_part("A", PartInput::default(), None)?;
    s.add_scene("S")?;
    s.add_macro("M", part)?;
    s.commit()?;
    let file = home.0.join("ids");
    s.save_performance(&path(&file))?;
    let document = text(&file.join("performance.json"))?;
    let mut checked = 0;
    for (kind, edits) in [
        ("part", vec![("\"id\":1,\"name\":\"A\",\"input\"", "\"id\":@,\"name\":\"A\",\"input\""), ("\"part\":1,", "\"part\":@,")]),
        ("scene", vec![("\"id\":1,\"name\":\"S\"", "\"id\":@,\"name\":\"S\""), ("\"scene\":1,", "\"scene\":@,")]),
        ("control", vec![("\"id\":1,\"part\":1,\"name\":\"M\"", "\"id\":@,\"part\":1,\"name\":\"M\"")]),
    ] {
        for id in ["4294967295", "4000000000"] {
            let copy = home.0.join(format!("ids-{kind}-{id}"));
            copy_folder(&file, &copy)?;
            for (from, to) in &edits {
                if document.contains(from) {
                    edit(&copy, from, &to.replace('@', id))?;
                    checked += 1;
                }
            }
            let mut t = session(BLOCK)?;
            let loaded = t.load_performance(&path(&copy), false);
            if id == "4294967295" {
                let why = loaded.err().ok_or(format!("a {kind} ID of {id} is refused"))?;
                assert!(why.contains("no ID after it"), "{kind}: {why}");
            } else {
                loaded.map_err(|e| format!("a large {kind} ID loads: {e}"))?;
                let next = match kind {
                    "part" => t.add_part("B", PartInput::default(), None)?,
                    "scene" => t.add_scene("T")?,
                    _ => t.add_macro("N", part)?,
                };
                assert_eq!(next, 4_000_000_001, "the next {kind} takes the ID after the largest");
            }
        }
    }
    assert!(checked >= 6, "the document's own text was edited: {document}");
    Ok(())
}

/// A prepared Performance is not loaded again by preparing it again; a plugin added meanwhile takes an ID after the prepared
/// ones and goes with the old Performance; one saved over since is read again; and it carries its controls' overrides.
#[test]
fn what_is_prepared_is_kept_and_read_again() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("performance-prepare")?;
    place("", 0);
    let file = home.0.join("original");
    let mut original = session(BLOCK)?;
    instrument(&mut original, &synth)?;
    original.set_tempo(137.0)?;
    original.save_performance(&path(&file))?;
    let mut a = session(BLOCK)?;
    let old = instrument(&mut a, &synth)?;
    block(&mut a, BLOCK)?;
    assert!(a.prepare_performance(&path(&file))?, "prepared ahead");
    block(&mut a, BLOCK)?;
    let loads = oscairn_clap_host::plugin_instances_loaded();
    assert!(a.prepare_performance(&path(&file))? && oscairn_clap_host::plugin_instances_loaded() == loads, "preparing the one prepared keeps it, loading nothing");
    let between = a.add("between", &synth, "")?;
    a.commit()?;
    block(&mut a, BLOCK)?;
    a.load_performance(&path(&file), false)?;
    let synth_now = node(&a, "synth")?;
    assert!(synth_now != old && synth_now < between, "the prepared ones' IDs come first: {old} {synth_now} {between}");
    assert!(a.node_name(old).is_none() && a.node_name(between).is_none(), "the old node IDs are invalid");

    // Saved over after it was prepared: the load reads it again.
    let resaved = home.0.join("resaved");
    copy_folder(&file, &resaved)?;
    assert!(a.prepare_performance(&path(&resaved))?, "prepared again");
    std::thread::sleep(std::time::Duration::from_millis(10));
    edit(&resaved, "\"tempo\":137", "\"tempo\":90")?;
    a.load_performance(&path(&resaved), false)?;
    block(&mut a, BLOCK)?;
    assert_eq!(a.transport_state().tempo, 90.0, "a Performance saved over since it was prepared is read again");

    // A prepared Performance carries its physical controls' overrides, as a direct load does.
    let synth_now = node(&a, "synth")?;
    a.assign("knob:1", Assignment { kind: AssignmentKind::Parameter, node: synth_now, param: 1, id: 0 }, 0, false)?;
    let assigned = home.0.join("assigned");
    a.save_performance(&path(&assigned))?;
    assert!(a.prepare_performance(&path(&assigned))?, "prepared with overrides");
    a.load_performance(&path(&assigned), false)?;
    let synth_now = node(&a, "synth")?;
    let overrides = a.assignments();
    assert!(matches!(overrides, [o] if o.control == "knob:1" && o.target.node == synth_now), "overrides carried by the prepared one: {overrides:?}");
    assert!(!a.prepare_performance("")?, "letting go of a prepared one");
    Ok(())
}

// performance.cpp's native(): a configured Performance (a sequencer, a synth with two sounds, a delay with an effect context sharing
// its engine) saved, loaded into a Session that plays, and compared with one configured by hand.

fn seq_length(pattern: u32, track: u32) -> u32 {
    pattern * 10000 + track * 1000 + 50
}
/// The step sequencer's parameter for step `index` of a track: kind 1 gate, 2 note, 3 lock.
fn seq_step(pattern: u32, track: u32, kind: u32, index: u32) -> u32 {
    pattern * 10000 + track * 1000 + kind * 100 + index
}
/// The sequencer's `parameterId(index)`: two, four a track, then each pattern's track's length and 3 * 16 steps.
fn seq_id(index: u32) -> u32 {
    if index < 2 {
        return index + 1;
    }
    let index = index - 2;
    if index < 8 {
        return 10 + (index / 4) * 10 + index % 4;
    }
    let index = index - 8;
    let (bank, member) = (index / 49, index % 49);
    if member == 0 {
        seq_length(bank / 2, bank % 2)
    } else {
        seq_step(bank / 2, bank % 2, (member - 1) / 16 + 1, (member - 1) % 16)
    }
}
const SEQ_PARAMETERS: u32 = 2 + 4 * 2 + 2 * 2 * 49;

/// One block of the Session's own, the allocator watching, nothing allocated in it.
fn run(s: &mut Rig) -> Res<([f32; BLOCK], [f32; BLOCK])> {
    let (mut l, mut r) = ([0f32; BLOCK], [0f32; BLOCK]);
    let before = FORBIDDEN_ALLOCATIONS.load(Ordering::Relaxed);
    FORBID.with(|f| f.set(true));
    let ok = s.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], BLOCK as u32);
    FORBID.with(|f| f.set(false));
    assert!(ok, "render");
    assert_eq!(FORBIDDEN_ALLOCATIONS.load(Ordering::Relaxed), before, "a block allocated");
    Ok((l, r))
}
fn configure(s: &mut Rig, synth: &str, delay: &str, seq: &str) -> Res {
    let (n, d) = (s.add("synth", synth, "")?, s.add("delay", delay, "")?);
    let e = s.add_effect_context("long-echo", d)?;
    let q = s.add("sequencer", seq, "")?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_notes(q, n)?;
    s.connect_route(&Connection { from: (n, 1, 0), to: (d, 0, 0), channels: 2, gain: 1.0, live: [0; 4] })?;
    s.connect_route(&Connection { from: (n, 2, 0), to: (e, 0, 0), channels: 2, gain: 1.0, live: [0; 4] })?;
    s.connect_audio(d, GRAPH_OUTPUT)?;
    s.connect_audio(e, GRAPH_OUTPUT)?;
    s.map_parameter(q, 0, n, 3)?;
    s.commit()?;
    let a = s.prepare_sound(n, "Detuned saws", &[(4, 1.0), (5, 7.0), (8, 1.0)], "", "", "", "", "").map_err(|e| e.message)?;
    let b = s.prepare_sound(n, "Square vibrato", &[(4, 2.0), (6, 18.0), (7, 70.0), (8, 2.0)], "", "", "", "", "").map_err(|e| e.message)?;
    assert!(s.select_sound(n, a, 0).map_err(|e| e.message)? && s.select_sound(n, b, 1).map_err(|e| e.message)?, "select patches");
    assert!(s.set_parameter(d, 1, 0.125)? && s.set_parameter(d, 2, 0.2)? && s.set_parameter(e, 1, 0.75)? && s.set_parameter(e, 2, 0.7)?, "effect parameters");
    assert!(s.set_parameter(q, 200, 48.0)? && s.set_parameter(q, 101, 0.0)?, "sequence edits");
    s.set_tempo(137.0)?;
    for pattern in 0..2 {
        for track in 0..2 {
            assert!(s.set_parameter(q, seq_length(pattern, track), f64::from(16 - pattern * 3 - track * 4))?, "track length");
            for step in 0..16 {
                assert!(s.set_parameter(q, seq_step(pattern, track, 2, step), f64::from(40 + pattern * 12 + track * 7 + step))?, "pattern note");
                assert!(s.set_parameter(q, seq_step(pattern, track, 1, step), f64::from((step + track) % 3 != 1))?, "pattern gate");
                assert!(s.set_parameter(q, seq_step(pattern, track, 3, step), f64::from(step) / 16.0)?, "pattern lock");
            }
        }
    }
    s.set_parameter(q, 13, 1.0)?; // lock scope of track 0
    s.set_parameter(q, 21, 0.0)?; // mute of track 1
    s.set_parameter(q, 1, 1.0)?; // requested pattern
    run(s)?;
    s.service()
}
/// Two Sessions playing the same notes sound the same, sample for sample, for 1100 blocks.
fn compare(a: &mut Rig, b: &mut Rig) -> Res {
    let mut energy = 0.0_f64;
    a.set_playing(true);
    b.set_playing(true);
    for block in 0..1100 {
        for (on, at, key, channel) in [(true, 3, 60, 0), (true, 35, 60, 1), (false, 200, 60, 0), (false, 240, 60, 1)] {
            if block == at {
                a.note(on, key, if on { 0.7 } else { 0.0 }, channel)?;
                b.note(on, key, if on { 0.7 } else { 0.0 }, channel)?;
            }
        }
        let (x, y) = (run(a)?, run(b)?);
        assert!(x == y, "restored output differs from the fresh reference at block {block}");
        energy += x.0.iter().map(|v| f64::from(v * v)).sum::<f64>();
    }
    assert!(energy > 1.0, "audible restored output");
    a.set_playing(false);
    b.set_playing(false);
    Ok(())
}

#[test]
fn a_configured_performance_restores_its_sequencer_sounds_and_effect_contexts() -> Res {
    let Some([synth, delay, seq]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    let home = Home::new("performance-native")?;
    place("", 0);
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off"); // restored and fresh output compared sample for sample
    let mut original = session(BLOCK)?;
    configure(&mut original, &synth, &delay, &seq)?;
    let file = home.0.join("original");
    original.save_performance(&path(&file))?;
    assert!(original.save_performance(&path(&file)).is_err(), "a save does not write over one that is there");
    let (mut a, mut b) = (session(BLOCK)?, session(BLOCK)?);
    configure(&mut a, &synth, &delay, &seq)?;
    configure(&mut b, &synth, &delay, &seq)?;
    let old = node(&a, "synth")?;
    // Prepared ahead while the old one plays (RFC 0021): the cue only publishes it. A plugin added meanwhile takes an ID after the
    // prepared ones and goes with the old Performance.
    a.note(true, 100, 1.0, 0)?;
    run(&mut a)?;
    assert!(a.prepare_performance(&path(&file))?, "prepared ahead");
    run(&mut a)?;
    let loads = oscairn_clap_host::plugin_instances_loaded();
    assert!(a.prepare_performance(&path(&file))? && oscairn_clap_host::plugin_instances_loaded() == loads, "preparing the one prepared keeps it, loading nothing");
    let between = a.add("between", &synth, "")?;
    a.commit()?;
    run(&mut a)?;
    a.service()?;
    a.load_performance(&path(&file), false)?;
    let now = node(&a, "synth")?;
    assert!(now != old && a.node_name(old).is_none() && a.node_name(between).is_none() && now < between, "old node IDs must become invalid");
    run(&mut a)?;
    run(&mut b)?; // adopt and flush parameter-only sequencer state
    // Seamless (RFC 0021): the note held through the change rings out on the old Performance's plugins; released, they go once
    // silent, leaving the restored one alone.
    let mut sounded = false; // through its delay, whose first echo comes after an eighth of a second
    for _ in 0..200 {
        let (l, _) = run(&mut a)?;
        sounded |= l.iter().any(|v| *v != 0.0);
        run(&mut b)?;
    }
    assert!(sounded, "the held note plays on through the change");
    a.note(false, 100, 0.0, 0)?;
    assert!(a.transport_state().beat == 0.0 && !a.transport_state().playing, "load stopped at beat zero");
    let sounds = a.sounds(node(&a, "synth")?)?;
    assert!(matches!(sounds.contexts.as_slice(), [_, b, c] if b.selected_channels == 1 && c.selected_channels == 2), "all contexts and channel assignments: {sounds:?}");
    let (qa, qb) = (node(&a, "sequencer")?, node(&b, "sequencer")?);
    for i in 0..SEQ_PARAMETERS {
        assert_eq!(a.parameter(qa, seq_id(i))?, b.parameter(qb, seq_id(i))?, "all track and pattern parameters restored: {}", seq_id(i));
    }
    // Its Delay contexts went into the engine already playing (RFC 0021), beside the old ones ringing out; saved meanwhile, the
    // engine is named by the new ones.
    let prepared = |s: &Rig, name: &str| -> Res<u32> { Ok(s.effect_resources(node(s, name)?)?.map_or(0, |r| r.prepared)) };
    assert!(prepared(&a, "delay")? == 4 && a.parameter(node(&a, "long-echo")?, 2)? == 0.7, "shared effect engine reused and independent state");
    a.save_performance(&home.path("ringing"))?;
    {
        let mut ringing = session(BLOCK)?;
        ringing.load_performance(&home.path("ringing"), false)?;
        assert_eq!(prepared(&ringing, "long-echo")?, 2, "saved while ringing out, still sharing");
    }
    // The live-configured reference must finish its parameter glides before comparison.
    for _ in 0..1000 + 48000 * 31 / BLOCK {
        run(&mut a)?; // and the old Performance's plugins ring out (30 s at most)
        run(&mut b)?;
    }
    a.service()?;
    run(&mut a)?;
    run(&mut b)?;
    a.service()?;
    assert!(a.leaving().is_empty() && prepared(&a, "delay")? == 2, "the old contexts gone, the engine kept");
    compare(&mut a, &mut b)?;
    // An engine without room for the whole group spills: the group gets an instance of its own.
    {
        let mut full = session(BLOCK)?;
        let engine = full.add("engine", &delay, "")?;
        for i in 0..14 {
            full.add_effect_context(&format!("context {i}"), engine)?;
        }
        full.commit()?;
        full.load_performance(&path(&file), false)?;
        assert_eq!(prepared(&full, "delay")?, 2, "a full engine spills to a new instance");
    }
    // Saving after the original effect interface was removed still preserves sharing.
    let delay_node = node(&original, "delay")?;
    original.disconnect(WireKind::Audio, delay_node, GRAPH_OUTPUT)?;
    original.remove(delay_node, false)?;
    original.commit()?;
    run(&mut original)?;
    original.service()?;
    original.save_performance(&home.path("orphan"))?;
    let mut orphan = session(BLOCK)?;
    orphan.load_performance(&home.path("orphan"), false)?;
    run(&mut orphan)?;
    assert_eq!(prepared(&orphan, "long-echo")?, 1, "surviving effect can become saved engine root");
    // Concurrent preparation, publication and saves never allocate in the render.
    let Rig { mut audio, mut s } = a;
    let (stop, rendered) = (std::sync::atomic::AtomicBool::new(false), AtomicUsize::new(0));
    let before = FORBIDDEN_ALLOCATIONS.load(Ordering::Relaxed);
    let done = std::thread::scope(|scope| {
        scope.spawn(|| {
            let (mut l, mut r) = ([0f32; BLOCK], [0f32; BLOCK]);
            while !stop.load(Ordering::Relaxed) {
                FORBID.with(|f| f.set(true));
                let ok = audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], BLOCK as u32);
                FORBID.with(|f| f.set(false));
                if ok {
                    rendered.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
        let done = (|| -> Res {
            for i in 0..12 {
                s.load_performance(&path(&file), false)?;
                s.service()?;
                s.save_performance(&home.path(&format!("live{i}")))?;
            }
            Ok(())
        })();
        stop.store(true, Ordering::Relaxed);
        done
    });
    done?;
    assert!(rendered.load(Ordering::Relaxed) > 0, "concurrent render");
    assert_eq!(FORBIDDEN_ALLOCATIONS.load(Ordering::Relaxed), before, "a load or a save allocated in the render");
    Ok(())
}

/// Plugins bundled with the app, saved where the app's plugin folder was (another device, the app moved), open from where it is
/// now, by format and ID: no stand-ins, the shared Delay engine too, and the next save names where they are now.
#[test]
fn bundled_plugins_saved_elsewhere_open_from_where_they_are_now() -> Res {
    let Some([synth, delay, seq]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    let home = Home::new("performance-moved")?;
    let [synth, delay, seq] = bundle(&home, [synth, delay, seq])?; // the app's plugin folder, with no fixture that crashes beside them
    place("", 0);
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    let mut original = session(BLOCK)?;
    configure(&mut original, &synth, &delay, &seq)?;
    let (file, moved) = (home.0.join("original"), home.0.join("moved"));
    original.save_performance(&path(&file))?;
    copy_folder(&file, &moved)?;
    for plugin in [&synth, &delay, &seq] {
        let name = Path::new(plugin).file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        edit(&moved, &in_json(plugin), &format!("/old/app/{name}"))?;
    }
    let mut s = session(BLOCK)?;
    s.load_performance(&path(&moved), false)?;
    let failures = s.session_status().failures;
    assert!(failures.is_empty(), "bundled plugins open from the app's folder as it is now: {failures:?}");
    assert_eq!(s.effect_resources(node(&s, "long-echo")?)?.map_or(0, |r| r.prepared), 2, "the shared Delay engine too");
    s.save_performance(&home.path("moved-saved"))?;
    let again = text(&home.0.join("moved-saved/performance.json"))?;
    assert!(again.contains(&in_json(&synth)) && !again.contains("/old/app/"), "saved again, where they are now");
    // Locked to another build of the same version: as for the saved path and the store, the build here loads (the lock names
    // digests, loading compares versions), and the next save locks it.
    let synth_lock = |doc: &str| -> String {
        let lock = doc.split(r#""lock":"#).nth(1).unwrap_or_default();
        let after = lock.split(r#""id":"org.oscairn.basic-synth""#).nth(1).unwrap_or_default();
        after.split(r#""sha256":""#).nth(1).and_then(|r| r.get(..64)).unwrap_or_default().to_owned()
    };
    let real = synth_lock(&again);
    assert_eq!(real.len(), 64, "the synth's lock entry");
    let other = home.0.join("other-build");
    copy_folder(&moved, &other)?;
    edit(&other, &real, &"0".repeat(64))?;
    let mut t = session(BLOCK)?;
    t.load_performance(&path(&other), false)?;
    let failures = t.session_status().failures;
    assert!(failures.is_empty(), "another build of the locked version loads, as from the store: {failures:?}");
    t.save_performance(&home.path("other-saved"))?;
    let relocked = text(&home.0.join("other-saved/performance.json"))?;
    assert!(!relocked.contains(&"0".repeat(64)) && synth_lock(&relocked) == real, "the lock then names the build that played");
    Ok(())
}
