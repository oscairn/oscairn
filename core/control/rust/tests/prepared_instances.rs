// SPDX-License-Identifier: AGPL-3.0-or-later
//! The instance pool of a plugin, as core/engine/tests/prepared_instances.cpp drove it with the MIDI fixture: sounds as prepared instances that
//! switch, hold, pin and retire by their notes, pedal and tails; a plugin's own tail owned by the instance that began it; the instance budget
//! and its slots; preparation, selection and retirement beside rendering; a state and a pool snapshot restoring one instance per sound; sound
//! states that name assets, and a made file kept by reference. The C++ test's guard against allocation on the audio thread, its
//! production-plugin run (`--production`) and its JSON-RPC part (sounds.get/prepare/discard, in remote_client.rs) are not repeated here.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, session, Direct, GraphRig, Home, Res};
use oscairn_clap_sys::oscairn_sound_parameter_t as Parameter;
use oscairn_control::session::{GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::Event;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: f64 = 48000.0;
const CORE_SPACE: u16 = 0; // the event layout
const PARAM_SIZE: u32 = 56;
const PARAM_VALUE: u16 = 5;
const MIDI: &str = "org.kick.test.midi";

fn note(on: bool, key: i16, velocity: f64, time: u32, channel: i16, id: i32) -> Event {
    let mut e = Event::note(on, key, velocity, time, channel, 0);
    e.set_i32(16, id);
    e
}
fn parameter(id: u32, note_id: i32, value: f64, time: u32) -> Event {
    let mut e = Event::header(PARAM_SIZE, time, CORE_SPACE, PARAM_VALUE, 0);
    e.set_u32(16, id);
    e.set_address(32, note_id, 0, 0, 60);
    e.set_f64(48, value);
    e
}
fn on(key: u8) -> Event {
    Event::midi(0x90, key, 100, 0)
}
fn off(key: u8) -> Event {
    Event::midi(0x80, key, 0, 0)
}

/// One plugin as the one node of a Graph, as the C++ test's `Instrument`.
struct Instrument {
    g: GraphRig,
    node: u32,
    gain: u32,
    left: Vec<f32>,
    right: Vec<f32>,
}
impl Instrument {
    fn new(path: &str, id: &str, gain: u32) -> Res<Instrument> {
        let mut g = GraphRig::new(RATE, 512)?;
        let node = if id.starts_with("urn:") {
            // An LV2 plugin's ports have the bundle's own IDs: wired by its main ports, mono output to both channels.
            let n = g.graph.add(path, id)?;
            g.graph.connect_notes(GRAPH_INPUT, n, &[]).map_err(|r| r.0.to_owned())?;
            g.graph.connect_nodes(n, GRAPH_OUTPUT).map_err(|r| r.0.to_owned())?;
            g.graph.commit(true).map_err(|r| r.0.to_owned())?;
            n
        } else {
            g.plug(path, id, &[])?
        };
        Ok(Instrument { g, node, gain, left: Vec::new(), right: Vec::new() })
    }
    fn host(&self) -> Arc<Host> {
        self.g.host(self.node)
    }
    fn run(&mut self, events: &[Event]) {
        let (ok, l, r) = self.g.block(512, events);
        assert!(ok, "prepared graph render");
        (self.left, self.right) = (l, r);
    }
    fn one(&mut self, e: Event) {
        self.run(&[e]);
    }
    fn prepare(&self, value: f64) -> Res<u32> {
        self.host().prepare_sound("Prepared", &[Parameter { id: self.gain, value }], "", "", "", "", "").map_err(|f| f.message)
    }
    fn select(&self, id: u32) -> bool {
        self.host().select_sound(id, -1).map_err(|f| f.message).unwrap()
    }
    fn discard(&self, id: u32, cut: bool) -> bool {
        self.host().discard_sound(id, cut).map_err(|f| f.message).unwrap()
    }
    fn voices(&self, id: u32) -> u32 {
        self.host().sound_contexts().into_iter().find(|s| s.id == id).expect("a sound of that id").active_voices
    }
    fn level(&self, value: f32, why: &str) {
        assert!((self.left[511] - value).abs() < 1e-6, "{why}: {} against {value}", self.left[511]);
    }
}

fn switching(path: &str, id: &str, gain: u32) -> Res {
    let mut s = Instrument::new(path, id, gain)?;
    assert!(s.host().sound_context_mode() == "instances" && s.host().sound_context_capacity() == 8, "hosted capability");
    // The graph's own beat event goes to every plugin each block: not a drop, or every block would tell clients their view was lost.
    for _ in 0..3 {
        s.run(&[]);
    }
    assert_eq!(s.host().output_event_drops(), 0, "the beat reaches a prepared instrument without counting as a drop");
    let (a, b) = (s.prepare(0.25)?, s.prepare(0.75)?);
    s.select(a);
    s.one(on(60));
    s.level(0.25, "first instance");
    s.select(b);
    s.run(&[]);
    s.level(0.25, "a switch leaves the held note on its instance");
    s.one(on(60));
    s.level(1.0, "both instances sound");
    assert!(!s.discard(a, true), "a held outgoing instance stays pinned");
    s.one(off(60));
    s.level(0.75, "the FIFO release reaches the outgoing MIDI instance");
    assert_eq!(s.voices(a), 0, "the outgoing instance has no voice");
    assert!(!s.discard(a, false), "an unknown tail requires an explicit retirement");
    assert!(s.discard(a, true), "explicit tail retirement");
    s.one(off(60));
    s.level(0.0, "the second FIFO release");
    assert_eq!(s.voices(b), 0, "the second FIFO release reaches the new instance");
    s.select(0);
    s.run(&[]);
    assert!(s.discard(b, true), "retire the second instance");
    let (c, d) = (s.prepare(0.25)?, s.prepare(0.75)?);
    assert!(c != a && !s.select(a), "context IDs are never reused");
    s.select(c);
    s.one(Event::midi(0xb0, 64, 127, 0));
    s.one(on(60));
    s.select(d);
    s.one(on(64));
    s.one(off(60));
    s.one(off(64));
    s.level(1.0, "the pedal holds the outgoing note");
    assert!(!s.discard(c, true), "sustain owns outgoing notes");
    s.one(Event::midi(0xb0, 64, 0, 0));
    s.level(0.0, "the pedal's release");
    assert!(s.discard(c, true), "the pedal's release unpins the outgoing instance");
    let e = s.prepare(0.25)?;
    s.host().select_sound(e, 1).map_err(|f| f.message)?;
    s.run(&[note(true, 60, 1.0, 0, 0, 1), note(true, 64, 1.0, 0, 1, 2)]);
    s.level(1.0, "two parts sound");
    s.one(note(false, 60, 0.0, 123, 0, 1));
    assert!(s.left[122] == 1.0 && s.left[123] == 0.25, "sample-exact owner release across parts: {} {}", s.left[122], s.left[123]);
    s.one(note(false, 64, 0.0, 0, 1, 2));
    s.level(0.0, "both parts released");
    s.select(e);
    s.select(0);
    assert!(!s.discard(e, true), "a pending selection pins the instance until an audio boundary");
    s.run(&[]);
    assert!(s.discard(e, true), "a canceled selection eventually retires");
    assert!(s.host().prepare_sound("Bad", &[Parameter { id: gain, value: 99.0 }], "", "", "", "", "").is_err_and(|f| f.kind == oscairn_clap_host::INVALID_ARGUMENT), "patch bounds validated");
    s.one(Event::note(true, 60, 1.0, 0, 0, 0));
    assert!(s.host().prepare_sound("Missing state", &[], "/no/such/oscairn/state", "", "", "", "").is_err(), "a bad state is rejected");
    s.run(&[]);
    s.level(0.5, "the held note goes on");
    s.host().panic();
    s.run(&[]);
    s.level(0.0, "panic");
    for _ in 0..1200 {
        s.one(on(60));
        s.one(off(60));
    }
    assert_eq!(s.voices(0), 0, "a synthetic NOTE_END prevents the outer graph's ledger from running out");
    Ok(())
}

#[test]
fn instances_switch_hold_pin_and_retire_by_their_notes_pedal_and_parts() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("prepared-switching")?;
    place("", 0);
    switching(&fixture, MIDI, 7)
}

#[test]
fn a_plugins_own_tail_belongs_to_the_instance_that_began_it() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("prepared-tails")?;
    place("", 0);
    let (mut s, mut reference) = (Instrument::new(&fixture, "org.kick.test.tail", 7)?, Instrument::new(&fixture, "org.kick.test.tail", 7)?);
    let (a, b, r) = (s.prepare(0.25)?, s.prepare(0.75)?, reference.prepare(0.25)?);
    s.select(a);
    reference.select(r);
    let (start, end) = (note(true, 60, 1.0, 0, 0, 41), note(false, 60, 0.0, 37, 0, 41));
    s.one(start);
    reference.one(start);
    s.select(b);
    let (note_scoped, key_scoped) = (parameter(7, 41, 0.5, 77), parameter(7, -1, 0.4, 77));
    s.one(note_scoped);
    reference.one(note_scoped);
    assert!(s.left == reference.left && s.left[76] == 0.25 && s.left[77] == 0.5, "a per-note parameter reaches the outgoing owner");
    s.one(key_scoped);
    reference.one(key_scoped);
    assert!(s.left == reference.left && s.left[77] == 0.4, "a key-scoped parameter reaches the outgoing owner");
    s.host().set_parameter(7, 0.6);
    s.run(&[]);
    reference.run(&[]);
    assert!(s.left == reference.left, "a global edit leaves the outgoing patch unchanged");
    s.one(end);
    reference.one(end);
    assert!(s.left == reference.left && s.voices(a) == 1, "the outgoing CLAP release matches an independent reference");
    assert!(!s.discard(a, true), "the CLAP voice remains owned until NOTE_END");
    s.run(&[]);
    reference.run(&[]);
    assert!(s.left == reference.left, "the outgoing tail survives a second block");
    s.run(&[]);
    reference.run(&[]);
    assert!(s.left == reference.left && s.voices(a) == 0, "NOTE_END maps back to the original owner");
    assert!(!s.discard(a, false) && s.discard(a, true), "an unknown plugin tail stays conservative even after its voice ends");
    Ok(())
}

#[test]
fn the_instance_budget_slots_and_coalesced_selections_are_bounded() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("prepared-bounds")?;
    place("", 0);
    let mut s = Instrument::new(&fixture, MIDI, 7)?;
    let ids: Vec<u32> = (0..7).map(|_| s.prepare(0.25)).collect::<Res<_>>()?;
    assert!(s.prepare(0.75).is_err(), "the instance budget is enforced");
    assert!(!s.discard(0, true), "the default sound is protected");
    assert!(s.discard(ids[0], false), "a never-processed slot can be reclaimed");
    let replacement = s.prepare(0.75)?;
    assert_ne!(replacement, ids[0], "slot reuse changes identity");
    for i in 0..100 {
        s.select(if i % 2 == 1 { replacement } else { ids[1] });
    }
    s.run(&[]);
    let selected = s.host().sound_contexts().into_iter().find(|c| c.id == replacement).expect("the replacement").selected_channels;
    assert_eq!(selected, 65535, "unapplied selections coalesce to the latest request");
    s.select(0);
    s.run(&[]);
    assert!(!s.discard(replacement, false), "even a quiet processed plugin may retain a future tail");
    assert!(s.discard(replacement, true), "explicit retirement of a previously processed slot");
    Ok(())
}

#[test]
fn instances_are_prepared_selected_and_retired_while_another_thread_renders() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("prepared-concurrent")?;
    place("", 0);
    let s = Instrument::new(&fixture, MIDI, 7)?;
    let (host, done, healthy) = (s.host(), AtomicBool::new(false), AtomicBool::new(true));
    let mut prepared = 0u32;
    std::thread::scope(|scope| {
        let (done, healthy) = (&done, &healthy);
        let mut audio = s;
        let events = [note(true, 60, 1.0, 0, 0, 1), note(false, 60, 0.0, 100, 0, 1)];
        let render = scope.spawn(move || {
            while !done.load(Acquire) {
                let (ok, ..) = audio.g.block(512, &events);
                healthy.fetch_and(ok, AcqRel);
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut i = 0;
        while prepared < 100 && Instant::now() < deadline {
            host.service();
            host.select_sound(0, -1).map_err(|f| f.message).unwrap();
            for c in host.sound_contexts() {
                if c.id != 0 {
                    host.discard_sound(c.id, true).map_err(|f| f.message).unwrap();
                }
            }
            if host.sound_contexts().len() < 8 {
                let value = if i % 2 == 1 { 0.25 } else { 0.75 };
                let id = host.prepare_sound("Prepared", &[Parameter { id: 7, value }], "", "", "", "", "").map_err(|f| f.message).unwrap();
                host.select_sound(id, -1).map_err(|f| f.message).unwrap();
                prepared += 1;
            }
            i += 1;
            std::thread::yield_now();
        }
        done.store(true, Release);
        render.join().unwrap();
    });
    assert!(healthy.load(Acquire) && prepared > 20, "concurrent preparation, selection, retirement and rendering: {prepared}");
    assert_eq!(host.statistics().control_silences, 0, "no instance refused a block during preparation");
    Ok(())
}

#[test]
fn a_saved_state_and_a_pool_snapshot_restore_one_instance_per_sound() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("prepared-persistence")?;
    place("", 0);
    let directory = home.path("clap");
    let raw = Direct::load(&fixture, MIDI, RATE, 512)?;
    assert!(raw.0.set_parameter(7, 0.25), "state gain");
    raw.0.save_state(&directory).map_err(|f| f.message)?;
    let mut s = Instrument::new(&fixture, MIDI, 7)?;
    s.one(on(60));
    let restored = s.host().prepare_sound("Saved", &[], &directory, "", "", "", "").map_err(|f| f.message)?;
    s.run(&[]);
    s.level(0.5, "the held note keeps the default sound");
    s.select(restored);
    s.one(on(64));
    s.level(0.75, "the restored state's instance adds its gain");
    s.one(off(60));
    s.level(0.25, "the first note ends");
    s.one(off(64));
    s.level(0.0, "the second note ends");
    // A pool restoring its snapshot loads only the plugins it lacks: its own instance takes the first sound (RFC 0021).
    let snapshot = home.path("clap-pool");
    s.host().save_snapshot(&snapshot).map_err(|f| f.message)?;
    let before = oscairn_clap_host::plugin_instances_loaded();
    let mut t = Instrument::new(&fixture, MIDI, 7)?;
    t.host().load_snapshot(&snapshot).map_err(|f| f.message)?;
    let contexts = t.host().sound_contexts();
    assert!(oscairn_clap_host::plugin_instances_loaded() - before == contexts.len() as u64 && contexts.len() >= 2, "a restored pool loads one instance per sound");
    t.select(contexts[1].id);
    t.one(on(60));
    t.level(0.25, "the second sound plays its gain");
    Ok(())
}

// The pool's instances resolve sound assets through the session's store (RFC 0009): a state naming one loads in a sound prepared from it and in a
// pool restoring its snapshot; a file the plugin made is kept by oscairn.assets' create in the user library and the Performance names the reference.
#[cfg(unix)] // the Session's own store for its plugins' assets
#[test]
fn sound_states_naming_assets_load_in_a_prepared_sound_and_in_a_restored_pool_and_a_made_file_is_kept_by_reference() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("prepared-assets")?;
    place("", 0);
    let samples = home.path("samples");
    std::fs::create_dir_all(&samples).map_err(|e| e.to_string())?;
    std::fs::write(format!("{samples}/tone.wav"), "tone").map_err(|e| e.to_string())?;
    let mut s = session(512)?;
    s.use_own_assets();
    let folder = s.register_asset_folder(&samples)?;
    let state = |name: &str, tail: &[u8]| -> Res<String> {
        let dir = home.path(name);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::write(format!("{dir}/plugin.id"), MIDI).map_err(|e| e.to_string())?;
        let bytes: Vec<u8> = 0.5f64.to_ne_bytes().iter().chain(tail).copied().collect();
        std::fs::write(format!("{dir}/state.clap"), bytes).map_err(|e| e.to_string())?;
        Ok(dir)
    };
    let named = state("asset-state", &[folder.library.as_bytes(), b"\0tone.wav"].concat())?;
    let n = s.add("pooled", &fixture, MIDI)?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    let sound = s.prepare_sound(n, "With asset", &[], &named, "", "", "", "").map_err(|f| format!("a pooled sound's state naming an asset: {}", f.message))?;
    s.select_sound(n, sound, 1).map_err(|f| f.message)?;
    let saved = home.path("asset-pool");
    s.save_performance(&saved)?;
    let mut t = session(512)?;
    t.use_own_assets();
    t.register_asset_folder(&samples)?;
    t.load_performance(&saved, false).map_err(|e| format!("a pool restoring a sound with an asset: {e}"))?;
    let pooled = t.node_id("pooled").ok_or("no pooled node")?;
    assert_eq!(t.sounds(pooled)?.contexts.len(), 2, "both sounds restored");
    // RFC 0009 step 3: the plugin's state names a reference, so the Performance opens with the made file gone.
    let made = home.path("made.wav");
    std::fs::write(&made, "recorded take").map_err(|e| e.to_string())?;
    let made_state = state("made-state", &[&[1u8][..], made.as_bytes()].concat())?;
    let take = t.prepare_sound(pooled, "Made", &[], &made_state, "", "", "", "").map_err(|f| format!("a state whose plugin creates an asset: {}", f.message))?;
    t.select_sound(pooled, take, 2).map_err(|f| f.message)?;
    let user = std::path::Path::new(&std::env::var("OSCAIRN_DATA_HOME").map_err(|e| e.to_string())?).join("assets").join("user");
    let kept: Vec<String> = std::fs::read_dir(&user).map_err(|e| format!("{}: {e}", user.display()))?.flatten().filter(|d| d.path().join("made.wav").is_file()).map(|d| d.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(kept.len(), 1, "the made file is in the user library: {kept:?}");
    let with_take = home.path("made-pool");
    t.save_performance(&with_take)?;
    std::fs::remove_file(&made).map_err(|e| e.to_string())?;
    let reference = format!("user\0{}/made.wav", kept[0]);
    let mut found = false;
    let mut pending = vec![std::path::PathBuf::from(&with_take)];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.file_name().is_some_and(|f| f == "state.clap") {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                found |= bytes.windows(reference.len()).any(|w| w == reference.as_bytes());
            }
        }
    }
    assert!(found, "its saved state names the reference, not the made file");
    let mut u = session(512)?;
    u.use_own_assets();
    u.load_performance(&with_take, false).map_err(|e| format!("a Performance whose plugin made an asset: {e}"))?;
    let pooled = u.node_id("pooled").ok_or("no pooled node")?;
    assert_eq!(u.sounds(pooled)?.contexts.len(), 3, "it opens with the made file gone");
    Ok(())
}

#[cfg(feature = "lv2")]
#[test]
fn an_lv2_instrument_switches_holds_and_restores_like_a_clap_one_and_pressure_reaches_the_outgoing_note() -> Res {
    let Some([lv2]) = fixtures(["OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let home = Home::new("prepared-lv2")?;
    place("", 0);
    const ID: &str = "urn:oscairn:test:instrument";
    let mut s = Instrument::new(&lv2, ID, 0)?;
    let (a, b) = (s.prepare(0.25)?, s.prepare(0.75)?);
    s.select(a);
    s.one(Event::midi(0x90, 60, 127, 0));
    s.select(b);
    s.one(Event::midi(0x90, 64, 127, 0));
    s.level(1.0, "two notes, two instances");
    s.one(Event::midi_at(0xa0, 60, 127, 111, 0));
    assert!(s.left[110] == 1.0 && s.left[111] == 1.25, "poly pressure reaches the outgoing key at the exact sample: {} {}", s.left[110], s.left[111]);
    s.one(Event::midi(0xd0, 127, 0, 0));
    s.level(2.0, "channel pressure reaches both");
    s.one(off(60));
    s.level(1.5, "the outgoing note ends");
    s.one(off(64));
    s.level(0.0, "the new note ends");
    drop(s);
    switching(&lv2, ID, 0)?;
    // A state saved from the plugin restores in a prepared sound, a preset prepares one, and a restored pool loads one instance per sound.
    let directory = home.path("lv2");
    let raw = Direct::load(&lv2, ID, RATE, 512)?;
    assert!(raw.0.set_parameter(0, 0.25), "state gain");
    raw.0.save_state(&directory).map_err(|f| f.message)?;
    let mut s = Instrument::new(&lv2, ID, 0)?;
    s.one(on(60));
    let restored = s.host().prepare_sound("Saved", &[], &directory, "", "", "", "").map_err(|f| f.message)?;
    s.run(&[]);
    s.level(0.5, "the held note keeps the default sound");
    s.select(restored);
    s.one(on(64));
    s.level(0.75, "the restored state adds its gain");
    s.one(off(60));
    s.level(0.25, "the first note ends");
    s.one(off(64));
    s.level(0.0, "the second note ends");
    let preset = s.host().prepare_sound("Preset", &[], "", "urn:oscairn:test:instrument-preset", "", "", "").map_err(|f| f.message)?;
    s.select(preset);
    s.one(on(60));
    s.level(0.75, "the preset's sound");
    let snapshot = home.path("lv2-pool");
    s.host().save_snapshot(&snapshot).map_err(|f| f.message)?;
    let before = oscairn_clap_host::plugin_instances_loaded();
    let mut t = Instrument::new(&lv2, ID, 0)?;
    t.host().load_snapshot(&snapshot).map_err(|f| f.message)?;
    let contexts = t.host().sound_contexts();
    assert!(oscairn_clap_host::plugin_instances_loaded() - before == contexts.len() as u64 && contexts.len() >= 2, "a restored pool loads one instance per sound");
    t.select(contexts[1].id);
    t.one(on(60));
    t.level(0.25, "the second sound plays its gain");
    Ok(())
}
