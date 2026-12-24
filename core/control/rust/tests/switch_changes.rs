// SPDX-License-Identifier: AGPL-3.0-or-later
//! performance_switch.cpp's counts and sample comparisons on the Rust Session: what a change between Performances takes over,
//! keeps, loads and leaves ringing, and that a Session which switched sounds, sample for sample, as one that opened the
//! file fresh. Rendering here is the test's own, block by block (no audio thread), so no block is ever lost.
//! The Performances are those of the C++ test: four parts (two Basic Synths on one instance, two plain instruments), each
//! through a Delay of its own, and a second one of the same plugins.
#![allow(clippy::indexing_slicing)] // the tests index what they have just checked the size of
mod common;
use common::*;
use oscairn_control::session::{Budget, ChainPlace, InputKind, NoteZone, PartInput};
use oscairn_control::Session;
use std::path::Path;

struct Fx {
    home: Home,
    synth: String,
    delay: String,
    instrument: String,
}
fn fx(name: &str) -> Res<Option<Fx>> {
    let Some([synth, delay, instrument]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(None) };
    let home = Home::new(name)?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    std::env::set_var("OSCAIRN_SHARING", "memory");
    std::env::set_var("OSCAIRN_AUDIO_CORES", "3");
    Ok(Some(Fx { home, synth, delay, instrument }))
}
fn zone(low: u8, high: u8) -> PartInput {
    PartInput { zones: vec![NoteZone { low_key: low, high_key: high, ..NoteZone::default() }], ..PartInput::default() }
}
fn sound(s: &mut Session, node: u32, name: &str, values: &[(u32, f64)]) -> Res {
    let id = s.prepare_sound(node, name, values, "", "", "", "", "").map_err(|e| e.message)?;
    s.select_sound(node, id, -1).map_err(|e| e.message)?;
    Ok(())
}
fn set(s: &mut Session, node: u32, param: u32, value: f64) -> Res {
    assert!(s.set_parameter(node, param, value)?, "parameter {param} of node {node} set");
    Ok(())
}
fn level(cpu: f64) -> Budget {
    Budget { cpu, ..Budget::default() }
}
/// A memory budget of `bytes` for plugins: what the Session itself holds beside.
fn allow(s: &mut Session, bytes: u64) -> Res {
    let big = 1u64 << 40;
    s.set_budget(Budget { memory: big, ..level(64.0) })?;
    let own = big - s.estimate("")?.budget.memory;
    s.set_budget(Budget { memory: bytes + own, ..level(64.0) })
}

impl Fx {
    /// A path for a Performance to be saved at, not used before (each placement saves its own).
    fn fresh(&self, name: &str) -> String {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        self.home.path(&format!("{name}-{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)))
    }
    /// Four parts, a quarter of the keyboard each: two Basic Synths (native sound contexts) and two plain instruments, each
    /// through a Delay of its own.
    fn shared(&self, name: &str, variant: u32) -> Res<String> {
        let file = self.fresh(name);
        let mut s = session(FRAMES)?;
        let v = f64::from(variant);
        for i in 0..4u8 {
            let tag = format!("{variant}-{i}");
            let plugin = if i % 2 == 1 { &self.instrument } else { &self.synth };
            let n = s.add(&format!("instrument {tag}"), plugin, "")?;
            let fx = s.add(&format!("delay {tag}"), &self.delay, "")?;
            let part = s.add_part(&format!("Part {tag}"), zone(32 * i, 32 * i + 31), None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            s.insert_into_part(part, 1, fx, ChainPlace::default())?;
            s.commit()?;
            let i = f64::from(i);
            if i % 2.0 == 1.0 {
                set(&mut s, n, 7, 0.3 + 0.2 * v + 0.05 * i)?;
            } else {
                sound(&mut s, n, &format!("Saw {tag}"), &[(4, 1.0 + v), (5, 3.0 + i)])?;
            }
            set(&mut s, fx, 1, 0.1 + 0.03 * v + 0.02 * i)?;
            set(&mut s, fx, 2, 0.3 + 0.1 * v)?;
        }
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
    /// `count` plain instruments, a part of three keys each.
    fn many(&self, name: &str, variant: u32, count: u8) -> Res<String> {
        let file = self.fresh(name);
        let mut s = session(FRAMES)?;
        for i in 0..count {
            let n = s.add(&format!("instrument {i}"), &self.instrument, "")?;
            let part = s.add_part(&format!("Part {i}"), zone(3 * i, 3 * i + 2), None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            s.commit()?;
            set(&mut s, n, 7, 0.2 + 0.3 * f64::from(variant) + 0.01 * f64::from(i))?;
        }
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
    /// Two Basic Synth parts, a quarter of the keyboard each, each playing its own sound.
    fn synths(&self, name: &str, variant: u32) -> Res<String> {
        let file = self.fresh(name);
        let mut s = session(FRAMES)?;
        for i in 0..2u32 {
            let tag = format!("{variant}-{i}");
            let n = s.add(&format!("synth {tag}"), &self.synth, "")?;
            let part = s.add_part(&format!("Part {tag}"), zone(32 * i as u8, 32 * i as u8 + 31), None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            s.commit()?;
            let v = f64::from(variant);
            sound(&mut s, n, &format!("Sound {tag}-0"), &[(1, 0.3 + 0.2 * v), (4, f64::from((variant + i) % 3)), (5, f64::from(3 + i + 2 * variant))])?;
        }
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
    /// `count` Basic Synth parts, ten keys each, saved with an instance each (full when the next was added, then emptied):
    /// read, they share.
    fn crowd(&self, name: &str, count: u8) -> Res<String> {
        let file = self.fresh(name);
        let mut s = session(FRAMES)?;
        let mut nodes = Vec::new();
        for i in 0..count {
            let n = s.add(&format!("crowd {i}"), &self.synth, "")?;
            let part = s.add_part(&format!("Part {i}"), zone(10 * i, 10 * i + 9), None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            s.commit()?;
            set(&mut s, n, 1, 0.2 + 0.05 * f64::from(i))?;
            set(&mut s, n, 5, f64::from(i))?;
            for _ in 0..7 {
                s.prepare_sound(n, "filler", &[], "", "", "", "", "").map_err(|e| e.message)?;
            }
            nodes.push(n);
        }
        blocks(&mut s, FRAMES, 2)?;
        for n in nodes {
            for c in s.sounds(n)?.contexts.into_iter().filter(|c| c.name == "filler") {
                s.discard_sound(n, c.id, false).map_err(|e| e.message)?;
            }
        }
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
    /// One Basic Synth part on the whole keyboard playing one sound: through a Delay when `delay`, at the part's `level`.
    fn ringing(&self, name: &str, variant: u32, synth: &str, delay: bool, level: f64, brightness: Option<f64>) -> Res<String> {
        let file = self.fresh(name);
        let mut s = session(FRAMES)?;
        let n = s.add("synth", synth, "")?;
        let part = s.add_part("Part", PartInput::default(), None)?;
        s.insert_into_part(part, 0, n, ChainPlace::default())?;
        if delay {
            let fx = s.add("delay", &self.delay, "")?;
            s.insert_into_part(part, 1, fx, ChainPlace::default())?;
            s.commit()?;
            set(&mut s, fx, 1, 0.25)?;
            set(&mut s, fx, 2, 0.5)?;
            set(&mut s, fx, 3, 0.6)?;
        }
        s.commit()?;
        s.set_part_level(part, level, false)?;
        let v = f64::from(variant);
        sound(&mut s, n, &format!("Ring {variant}"), &[(1, brightness.unwrap_or(0.4 + 0.3 * v)), (4, f64::from(variant % 3))])?;
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
}

/// What one change did: the instances it loaded, took over and kept as they were, and whether sounds were prepared beside.
#[derive(Debug)]
struct Switch {
    loaded: u64,
    reused: u64,
    kept: u64,
    beside: bool,
}
fn load(s: &mut Rig, to: &str) -> Res<Switch> {
    s.load_performance(to, false)?;
    let o = s.engine_timing(false).open;
    assert!(o.total > 0.0 && o.publish <= o.total && o.load + o.restore + o.reset + o.save <= o.read + 1e-3, "engine.timing's open times add up: {o:?}");
    Ok(Switch { loaded: o.loaded, reused: o.reused, kept: o.kept, beside: o.beside > 0.0 })
}
fn quiet(s: &mut Rig) -> Res {
    blocks(s, FRAMES, 48000 * 32 / 10 / FRAMES)
}
/// Blocks until the last Performance's nodes have rung out (at most 31 s).
fn gone(s: &mut Rig) -> Res {
    for _ in 0..48000 * 31 / FRAMES {
        if s.leaving().is_empty() {
            break;
        }
        block(s, FRAMES)?;
    }
    Ok(())
}
fn warm(s: &mut Rig) -> usize {
    s.engine_timing(false).instances.iter().filter(|i| !i.in_use).count()
}
fn rang(s: &mut Rig, blocks: usize) -> Res<bool> {
    let mut any = false;
    for _ in 0..blocks {
        let (l, r) = block(s, FRAMES)?;
        any |= l.iter().chain(&r).any(|&v| v != 0.0);
    }
    Ok(any)
}
fn said(s: &Session, text: &str) -> bool {
    s.session_status().notices.iter().any(|n| n.contains(text))
}

/// The same notes into a Session that switched and one that opened `file` fresh: every sample equal. The first notes at
/// block `start`; 0 plays one in the block the change is heard in.
fn compare(switched: &mut Rig, file: &str, what: &str, start: usize) -> Res {
    let mut fresh = session(FRAMES)?;
    fresh.load_performance(file, false)?;
    let mut energy = 0f64;
    for at in 0..600 {
        for key in [20, 60, 70, 100] {
            if at == start + key as usize % 7 {
                switched.note(true, key, 0.8, 0)?;
                fresh.note(true, key, 0.8, 0)?;
            }
            if at == 150 + key as usize % 5 {
                switched.note(false, key, 0.0, 0)?;
                fresh.note(false, key, 0.0, 0)?;
            }
        }
        let (x, y) = (block(switched, FRAMES)?, block(&mut fresh, FRAMES)?);
        assert!(x == y, "{what}: different at block {at}: a reused instance sounds as a fresh load of that state");
        energy += x.0.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
    }
    assert!(energy > 1e-3, "{what}: audible ({energy})");
    Ok(())
}

/// A -> B -> A -> B between Performances that share their plugins: every change takes all eight instances over, loads none,
/// prepares nothing beside, and sounds as a fresh open of the file.
#[test]
fn a_change_between_shared_plugins_takes_every_instance_over() -> Res {
    let Some(fx) = fx("switch-counts")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (a, b) = (fx.shared("a", 0)?, fx.shared("b", 1)?);
        let mut s = session(FRAMES)?;
        s.load_performance(&a, false)?;
        blocks(&mut s, FRAMES, 20)?;
        s.note(true, 60, 1.0, 0)?;
        blocks(&mut s, FRAMES, 20)?;
        s.note(false, 60, 0.0, 0)?;
        quiet(&mut s)?;
        let w = load(&mut s, &b)?;
        assert!(w.reused == 8 && !w.beside && w.loaded == 0, "{name}: every instance of A taken over by B, none loaded: {w:?}");
        compare(&mut s, &b, "A -> B", 3)?;
        quiet(&mut s)?;
        assert_eq!(warm(&mut s), 0, "{name}: nothing of A left to keep warm");
        let w = load(&mut s, &a)?;
        assert!(w.reused == 8 && !w.beside && w.kept == 0 && w.loaded == 0, "{name}: back to A: B's instances taken over: {w:?}");
        compare(&mut s, &a, "B -> A", 3)?;
        quiet(&mut s)?;
        let w = load(&mut s, &b)?;
        assert!(w.reused == 8 && !w.beside && w.kept == 0 && w.loaded == 0, "{name}: A -> B again: none loaded: {w:?}");
        compare(&mut s, &b, "A -> B again", 3)?;
    }
    Ok(())
}

/// A cut (the two would not fit together) keeps nothing warm, so it takes over every free playing instance, and a note held
/// through it is cut, said, and does not sound in the next Performance.
#[test]
fn a_cut_takes_over_every_playing_instance() -> Res {
    let Some(fx) = fx("switch-cut")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (a, b) = (fx.shared("a", 0)?, fx.shared("b", 1)?);
        let mut s = session(FRAMES)?;
        s.load_performance(&b, false)?;
        quiet(&mut s)?;
        s.set_budget(level(64.0))?;
        let both = s.estimate("")?.memory + s.estimate(&a)?.memory - 1;
        s.set_budget(Budget { memory: both, ..level(64.0) })?;
        assert!(!s.estimate(&a)?.seamless, "{name}: B -> A cuts");
        let w = load(&mut s, &a)?;
        assert!(w.reused == 8 && w.loaded == 0 && w.kept == 0, "{name}: a cut takes over every free playing instance: {w:?}");
        assert!(!said(&s, "notes could not ring out"), "{name}: a cut with nothing sounding says nothing of notes");
        // Off while this thread renders: a budget measures each block's wall time as its plugins' cost.
        s.set_budget(Budget::default())?;
        compare(&mut s, &a, "cut B -> A", 3)?;
        quiet(&mut s)?;
        // A cut takes over the instance a held note sounds through too: B then sounds as B opened fresh.
        s.note(true, 40, 1.0, 0)?;
        blocks(&mut s, FRAMES, 10)?;
        let room = s.estimate(&b)?.memory;
        allow(&mut s, room)?;
        assert!(!s.estimate(&b)?.seamless, "{name}: A -> B cuts");
        let w = load(&mut s, &b)?;
        assert!(w.reused == 8 && w.loaded == 0 && s.leaving().is_empty(), "{name}: a cut takes over the sounding instance too, nothing rings out: {w:?}");
        assert!(said(&s, "notes could not ring out"), "{name}: a cut of a held note is said: {:?}", s.session_status().notices);
        s.set_budget(Budget::default())?;
        s.note(false, 40, 0.0, 0)?;
        compare(&mut s, &b, "a cut with a note held", 3)?;
    }
    Ok(())
}

/// A load that fails changes nothing that plays: not at its start (a scene that is not there), and not in its last step
/// (a fourth instrument whose note ports differ, once three playing instances were taken over and given state): A then
/// sounds exactly as before the attempt.
#[test]
fn a_failed_load_changes_nothing_that_plays() -> Res {
    let Some(fx) = fx("switch-failed")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (a, b) = (fx.shared("a", 0)?, fx.shared("b", 1)?);
        let mut s = session(FRAMES)?;
        s.load_performance(&a, false)?;
        quiet(&mut s)?;
        load(&mut s, &b)?;
        quiet(&mut s)?;
        let both = s.estimate("")?.memory + s.estimate(&a)?.memory - 1;
        let cut = Budget { memory: both, ..level(64.0) };
        let edit = |from: &str, find: &str, with: &str, after: Option<&str>| -> Res<String> {
            let copy = Path::new(&fx.fresh("copy")).to_path_buf();
            let _ = std::fs::remove_dir_all(&copy);
            let status = std::process::Command::new("cp").arg("-R").arg(from).arg(&copy).status().map_err(|e| e.to_string())?;
            assert!(status.success());
            let document = copy.join("performance.json");
            let text = std::fs::read_to_string(&document).map_err(|e| e.to_string())?;
            let from_at = after.and_then(|a| text.find(a)).unwrap_or(0);
            let at = text[from_at..].find(find).ok_or_else(|| format!("{find} is in the copy"))? + from_at;
            std::fs::write(&document, format!("{}{with}{}", &text[..at], &text[at + find.len()..])).map_err(|e| e.to_string())?;
            Ok(copy.to_string_lossy().into_owned())
        };
        let values = |s: &Rig| -> Res<Vec<f64>> {
            let ids: Vec<u32> = s.graph().nodes().map(|(id, _)| id).collect();
            let mut v = Vec::new();
            for n in ids {
                for p in s.parameters(n)? {
                    v.push(s.parameter(n, p.id)?);
                }
            }
            Ok(v)
        };
        let sounds = |s: &Rig| -> usize { s.graph().nodes().map(|(id, _)| s.sounds(id).map_or(0, |x| x.contexts.len())).sum() };
        // (a)
        let broken = edit(&b, "\"scene\":0", "\"scene\":9", None)?;
        let (before, revision, held) = (values(&s)?, s.revision(), sounds(&s));
        s.set_budget(cut)?;
        assert!(s.load_performance(&broken, false).is_err(), "{name}: a scene that is not there is refused");
        assert!(s.revision() == revision && values(&s)? == before, "{name}: a failed load changes nothing that plays");
        assert_eq!(sounds(&s), held, "{name}: a failed load leaves no sound prepared beside");
        // (b)
        let refusing = edit(&b, "\"noteInputs\":1", "\"noteInputs\":2", Some("\"name\":\"instrument 1-3\""))?;
        let both = s.estimate("")?.memory + s.estimate(&refusing)?.memory - 1;
        s.set_budget(Budget { memory: both, ..level(64.0) })?;
        assert!(!s.estimate(&refusing)?.seamless, "{name}: A -> the refusing copy cuts");
        let why = s.load_performance(&refusing, false).err().ok_or("the fourth instrument is refused")?;
        assert!(why.contains("instrument 1-3"), "{name}: the load fails on the fourth instrument: {why}");
        s.set_budget(Budget::default())?;
        compare(&mut s, &b, "a load refused after taking instances over", 3)?;
    }
    Ok(())
}

/// A note held on A's second part through the change: its instrument rings out where it is, the silent ones are taken over,
/// and a Performance sharing nothing loads everything; what rang out is kept warm, taken over again on the way back and
/// let go on memory pressure.
#[test]
fn a_held_note_a_change_sharing_nothing_and_what_is_kept_warm() -> Res {
    let Some(fx) = fx("switch-warm")? else { return Ok(()) };
    let Some([sampler]) = fixtures(["OSCAIRN_TEST_INSTRUMENT"]) else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (a, b) = (fx.shared("a", 0)?, fx.shared("b", 1)?);
        // C shares no plugin with the others: four of the sample fixture's instruments.
        let c = {
            let file = fx.fresh("c");
            let mut s = session(FRAMES)?;
            for i in 0..4u8 {
                let n = s.add(&format!("sampler {i}"), &sampler, "")?;
                let part = s.add_part(&format!("Part {i}"), PartInput::default(), None)?;
                s.insert_into_part(part, 0, n, ChainPlace::default())?;
                s.commit()?;
            }
            blocks(&mut s, FRAMES, 2)?;
            s.save_performance(&file)?;
            file
        };
        let mut s = session(FRAMES)?;
        s.load_performance(&a, false)?;
        quiet(&mut s)?;
        load(&mut s, &b)?;
        quiet(&mut s)?;
        load(&mut s, &a)?;
        quiet(&mut s)?;
        s.note(true, 60, 1.0, 0)?;
        blocks(&mut s, FRAMES, 10)?;
        let w = load(&mut s, &b)?;
        assert!(w.reused == 7 && !w.beside && w.loaded == 1, "{name}: A's silent instances taken over, the sounding one not: {w:?}");
        assert!(rang(&mut s, 50)?, "{name}: the held note plays on through the change");
        s.note(false, 60, 0.0, 0)?;
        gone(&mut s)?;
        assert!(s.leaving().is_empty(), "{name}: the old instances go once rung out");
        let w = load(&mut s, &c)?;
        assert!(w.reused == 0 && w.loaded == 4, "{name}: nothing to take over: {w:?}");
        gone(&mut s)?;
        assert_eq!(warm(&mut s), 3, "{name}: B's instruments and A's sounding one kept warm once rung out");
        let t = s.engine_timing(false);
        let idle = t.instances.iter().filter(|i| !i.in_use && i.idle > 0.0).count();
        assert!(idle == 3 && t.instances.len() == 7, "{name}: engine.timing lists the instances, those kept warm idle: {idle} of {}", t.instances.len());
        let w = load(&mut s, &b)?;
        assert!(w.reused == 2 && w.kept == 2 && w.loaded == 5 && warm(&mut s) == 1, "{name}: the instances kept warm taken over, not given their state again: {w:?}");
        compare(&mut s, &b, "kept warm -> B", 3)?;
        gone(&mut s)?;
        assert_eq!(warm(&mut s), 5, "{name}: C's instruments and A's instrument kept warm");
        assert!(s.memory_pressure() && warm(&mut s) == 0, "{name}: let go on memory pressure");
    }
    Ok(())
}

/// 34 instruments, one holding a note: the 33 free ones are taken over, the sounding one never, and it is kept warm once
/// rung out; back, all 34 are taken over; a Performance sharing nothing keeps 32 warm, the bound.
#[test]
fn thirty_four_instruments() -> Res {
    let Some(fx) = fx("switch-34")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (m, n) = (fx.many("m", 0, 34)?, fx.many("n", 1, 34)?);
        let other = fx.shared("a", 0)?;
        let mut t = session(FRAMES)?;
        t.load_performance(&m, false)?;
        quiet(&mut t)?;
        t.note(true, 1, 1.0, 0)?;
        blocks(&mut t, FRAMES, 10)?;
        let w = load(&mut t, &n)?;
        assert!(w.reused == 33 && w.loaded == 1, "{name}: the free instances taken over, the sounding one not: {w:?}");
        t.note(false, 1, 0.0, 0)?;
        gone(&mut t)?;
        assert_eq!(warm(&mut t), 1, "{name}: the sounding one kept warm once rung out");
        let w = load(&mut t, &m)?;
        assert!(w.reused == 34 && w.loaded == 0, "{name}: back to M: every instance taken over, none loaded: {w:?}");
        load(&mut t, &other)?;
        gone(&mut t)?;
        assert_eq!(warm(&mut t), 32, "{name}: 32 kept warm");
    }
    Ok(())
}

/// Two Basic Synth parts on one instance: the next Performance's sounds go beside in that instance, nothing is loaded and
/// no state is given; a held note rings out in its own sound through its own node; changing back and forth, prepared ahead,
/// and spilling to a second instance when twelve parts do not fit.
#[test]
fn a_shared_engine_is_claimed_across_a_change() -> Res {
    let Some(fx) = fx("switch-claimed")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (d, e) = (fx.synths("d", 0)?, fx.synths("e", 1)?);
        let f = fx.crowd("f", 12)?;
        let engines = |s: &Rig| -> usize { s.graph().nodes().filter(|(id, _)| s.sounds(*id).is_ok_and(|x| x.capacity > 0)).count() };
        let mut t = session(FRAMES)?;
        let w = load(&mut t, &d)?;
        assert_eq!(w.loaded, 1, "{name}: D's two synth parts on one instance: {w:?}");
        assert_eq!(engines(&t), 2, "{name}: two synth nodes");
        quiet(&mut t)?;
        t.note(true, 20, 1.0, 0)?;
        blocks(&mut t, FRAMES, 10)?;
        let w = load(&mut t, &e)?;
        assert!(w.loaded == 0 && w.reused == 2 && !w.beside && w.kept == 0, "{name}: E's sounds prepared beside D's in D's instance: {w:?}");
        assert_eq!(t.leaving().len(), 2, "{name}: D's nodes ring out on the instance E's play on");
        blocks(&mut t, FRAMES, 20)?;
        assert!(rang(&mut t, 20)?, "{name}: the held note plays on through the change");
        assert!(!t.leaving().is_empty(), "{name}: the held note's node still rings out");
        t.note(false, 20, 0.0, 0)?;
        quiet(&mut t)?;
        gone(&mut t)?;
        assert!(t.leaving().is_empty(), "{name}: D's nodes gone once rung out");
        compare(&mut t, &e, "synths D -> E", 3)?;
        gone(&mut t)?;
        for _ in 0..2 {
            let w = load(&mut t, &d)?;
            assert!(w.loaded == 0 && w.reused == 2, "{name}: back to D: its sounds beside E's, nothing loaded: {w:?}");
            compare(&mut t, &d, "synths E -> D", 3)?;
            gone(&mut t)?;
            let w = load(&mut t, &e)?;
            assert!(w.loaded == 0 && w.reused == 2, "{name}: D -> E again: nothing loaded: {w:?}");
            compare(&mut t, &e, "synths D -> E again", 3)?;
            gone(&mut t)?;
        }
        load(&mut t, &d)?;
        gone(&mut t)?;
        assert!(t.prepare_performance(&e)?, "{name}: E prepared ahead");
        let w = load(&mut t, &e)?;
        assert_eq!(w.loaded, 0, "{name}: prepared ahead beside D's: nothing loaded: {w:?}");
        compare(&mut t, &e, "synths D -> E prepared ahead", 3)?;
        gone(&mut t)?;
        let w = load(&mut t, &f)?;
        assert!(w.reused >= 1 && w.loaded == 1, "{name}: too little room in E's instance: F spills to one more: {w:?}");
        compare(&mut t, &f, "synths E -> F (no room)", 3)?;
        gone(&mut t)?;
        let w = load(&mut t, &e)?;
        assert!(w.reused == 0 && w.loaded == 1, "{name}: no instance with room: E spills to an instance of its own: {w:?}");
        compare(&mut t, &e, "synths F -> E (full)", 3)?;
        gone(&mut t)?;
        // Other ports: a node whose saved note ports differ is refused as a fresh load is, leaving no sound prepared beside.
        let odd = fx.fresh("odd");
        let _ = std::fs::remove_dir_all(&odd);
        assert!(std::process::Command::new("cp").args(["-R", &d, &odd]).status().map_err(|e| e.to_string())?.success());
        let document = Path::new(&odd).join("performance.json");
        let text = std::fs::read_to_string(&document).map_err(|e| e.to_string())?;
        assert!(text.contains("\"noteInputs\":1"));
        std::fs::write(&document, text.replacen("\"noteInputs\":1", "\"noteInputs\":2", 1)).map_err(|e| e.to_string())?;
        let why = t.load_performance(&odd, false).err().ok_or("other ports are refused")?;
        assert!(why.contains("note port layout changed"), "{name}: refused as a fresh load is: {why}");
        for file in [&d, &e] {
            let w = load(&mut t, file)?;
            gone(&mut t)?;
            assert_eq!(w.loaded, 0, "{name}: no sound left beside what plays: {w:?}");
        }
    }
    Ok(())
}

/// The same Performance loaded again (issue 9): a silent synth holding the node's state is taken over, as the Delay is,
/// instead of its sound being prepared beside again; one sounding is kept as it is, and taken over the next time.
#[test]
fn the_same_performance_loaded_again() -> Res {
    let Some(fx) = fx("switch-again")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let again = fx.ringing("again", 0, &fx.synth, true, 0.5, None)?;
        let mut t = session(FRAMES)?;
        load(&mut t, &again)?;
        quiet(&mut t)?;
        let w = load(&mut t, &again)?;
        assert!(w.reused == 2 && !w.beside && w.loaded == 0 && w.kept >= 1, "{name}: loaded again, silent: the synth taken over, no sound beside: {w:?}");
        compare(&mut t, &again, "again: J -> J, silent", 3)?;
        quiet(&mut t)?;
        t.note(true, 60, 0.8, 0)?;
        blocks(&mut t, FRAMES, 10)?;
        let w = load(&mut t, &again)?;
        assert!(!w.beside && w.loaded == 0 && w.kept == 2, "{name}: a note held: the synth and its Delay kept as they are, nothing beside them: {w:?}");
        assert!(rang(&mut t, 20)?, "{name}: the held note plays on through the change");
        t.note(false, 60, 0.0, 0)?;
        quiet(&mut t)?;
        quiet(&mut t)?;
        let w = load(&mut t, &again)?;
        assert!(w.reused == 2 && !w.beside && w.loaded == 0, "{name}: after sounds beside, silent: the synth taken over: {w:?}");
        compare(&mut t, &again, "again: after sounds beside", 3)?;
    }
    Ok(())
}

// ---- Ringing out through the outgoing chain (RFC 0021) ----

/// An effect by plugin path and ID ("" for the plugin's only one).
#[derive(Clone, Copy)]
struct Effect<'a> {
    path: &'a str,
    id: &'a str,
}
const PLAIN: &str = "org.kick.test.effect";

impl Fx {
    /// A copy of `plugin` under another name, in the folder the test's Sessions look in too: a build of its own, so an
    /// instance of one is never taken over for the other.
    fn copy(&self, name: &str, plugin: &str) -> Res<String> {
        let folder = self.home.0.join("copies");
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let folder = folder.canonicalize().map_err(|e| e.to_string())?;
        let to = folder.join(format!("{name}{}", Path::new(plugin).extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()))));
        if Path::new(plugin).is_file() && !to.exists() {
            std::fs::copy(plugin, &to).map_err(|e| format!("{plugin}: {e}"))?;
        } else if !to.exists() { // a macOS bundle
            assert!(std::process::Command::new("cp").arg("-R").arg(plugin).arg(&to).status().map_err(|e| e.to_string())?.success(), "{plugin} is copied");
        }
        Ok(to.to_string_lossy().into_owned())
    }
    fn effect(&self, s: &mut Session, name: &str, e: Effect, setting: f64) -> Res<u32> {
        let fx = s.add(name, e.path, e.id)?;
        if e.id.is_empty() {
            set(s, fx, 1, 0.25)?;
            set(s, fx, 2, setting)?;
            set(s, fx, 3, setting)?;
        } else {
            set(s, fx, 7, setting)?;
        }
        Ok(fx)
    }
    /// One Basic Synth part on the whole keyboard playing one sound marked by `brightness`: through `insert` when given, and
    /// sending to a bus through `send`; `setting` sets the effects. With `pair`, two such parts, the keyboard's lower and upper
    /// halves, the second through an insert alone. With `empty`, the first part also sends at level 0 to an empty bus, muted at
    /// a quarter level, as the converter writes a bus it did not build.
    #[allow(clippy::too_many_arguments)]
    fn chained(&self, name: &str, synth: &str, insert: Option<Effect>, send: Option<Effect>, brightness: f64, setting: f64, pair: bool, empty: bool) -> Res<String> {
        let file = self.fresh(name);
        let mut s = session(FRAMES)?;
        let mut synths = Vec::new();
        for i in 0..if pair { 2u8 } else { 1 } {
            let n = s.add(&format!("synth {i}"), synth, "")?;
            let input = if pair { zone(64 * i, 64 * i + 63) } else { PartInput::default() };
            let part = s.add_part(&format!("Part {i}"), input, None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            if let Some(e) = insert {
                let fx = self.effect(&mut s, &format!("insert {i}"), e, setting)?;
                s.insert_into_part(part, 1, fx, ChainPlace::default())?;
            }
            if let (Some(e), 0) = (send, i) {
                let bus = s.add_part("Bus", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
                let fx = self.effect(&mut s, "send", e, setting)?;
                s.insert_into_part(bus, 0, fx, ChainPlace::default())?;
                s.set_send(part, bus, Some(0.5))?;
            }
            if let (true, 0) = (empty, i) {
                let bus = s.add_part("Reverb (not built yet)", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
                s.set_part_level(bus, 0.25, true)?;
                s.set_send(part, bus, Some(0.0))?;
            }
            synths.push(n);
        }
        s.commit()?;
        for (i, n) in synths.into_iter().enumerate() {
            sound(&mut s, n, &format!("Chained {brightness} {i}"), &[(1, brightness), (4, (1 + i) as f64)])?;
        }
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        if empty {
            // The converter writes the send wire to its muted empty bus unmuted, at level 0: the saved Performance made so.
            let document = Path::new(&file).join("performance.json");
            let text = std::fs::read_to_string(&document).map_err(|e| e.to_string())?;
            let muted = r#""level":0,"pan":0,"mute":true"#;
            assert!(text.contains(muted), "the send wire to the empty bus");
            std::fs::write(&document, text.replacen(muted, r#""level":0,"pan":0,"mute":false"#, 1)).map_err(|e| e.to_string())?;
        }
        Ok(file)
    }
}

/// The ring-out routes the open Performance's nodes hold.
fn ring_out_routes(s: &Rig) -> usize {
    s.graph().nodes().map(|(id, _)| s.graph().ring_out_routes(id)).sum()
}
fn energy(l: &[f32]) -> f64 {
    l.iter().map(|v| f64::from(*v) * f64::from(*v)).sum()
}
/// graph.get's routing leaves the ring-out ports out.
fn ring_out_hidden(s: &mut Rig) -> bool {
    !ask(&mut oscairn_control::JsonRpc::new(), s, "graph.get", "{}").contains(r#""fromPort":4294967294"#)
}
/// Both Sessions given the same note events at those blocks (key, on, velocity), `blocks` of them rendered; whether every sample
/// was equal, and the energy of the first and what came after block `tail`.
fn render_both(t: &mut Rig, r: &mut Rig, blocks: usize, events: &[(usize, i32, bool, f64)], tail: usize) -> Res<(bool, f64, f64)> {
    let (mut same, mut energy_all, mut energy_tail) = (true, 0.0, 0.0);
    for at in 0..blocks {
        for &(when, key, on, velocity) in events.iter().filter(|e| e.0 == at) {
            let _ = when;
            t.note(on, key, velocity, 0)?;
            r.note(on, key, velocity, 0)?;
        }
        let (x, y) = (block(t, FRAMES)?, block(r, FRAMES)?);
        if x != y && same {
            eprintln!("  different at block {at}");
            same = false;
        }
        energy_all += energy(&x.0);
        if at >= tail {
            energy_tail += energy(&x.0);
        }
    }
    Ok((same, energy_all, energy_tail))
}

/// G is a Basic Synth through a Delay at half level, H the same synth dry at full level. A note held on G through the change
/// to H rings out through G's Delay and level, the incoming sound through H's: the same, sample for sample, as in a Session
/// that loads H's copy of the synth (so nothing is prepared beside and G's instance rings out on its own). And back, H's dry
/// tail straight to the outputs.
#[test]
fn the_outgoing_sound_rings_out_through_the_outgoing_chain() -> Res {
    let Some(fx) = fx("switch-ring-chain")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let copy = fx.copy("synth-copy", &fx.synth)?;
        let g = fx.ringing("g", 0, &fx.synth, true, 0.5, None)?;
        let h = fx.ringing("h", 1, &fx.synth, false, 1.0, None)?;
        let hcopy = fx.ringing("h-copy", 1, &copy, false, 1.0, None)?;
        let (mut t, mut r) = (session(FRAMES)?, session(FRAMES)?);
        load(&mut t, &g)?;
        load(&mut r, &g)?;
        quiet(&mut t)?;
        quiet(&mut r)?;
        t.note(true, 60, 0.8, 0)?;
        r.note(true, 60, 0.8, 0)?;
        blocks(&mut t, FRAMES, 10)?;
        blocks(&mut r, FRAMES, 10)?;
        let (wt, wr) = (load(&mut t, &h)?, load(&mut r, &hcopy)?);
        assert!(wt.beside && wt.loaded == 0, "{name}: G's synth given H's sound beside: {wt:?}");
        assert!(!wr.beside && wr.loaded == 1, "{name}: the reference loads H's copy: {wr:?}");
        assert_eq!(ring_out_routes(&t), 2, "{name}: the held sound's ring-out routed into G's Delay");
        assert!(ring_out_hidden(&mut t), "{name}: the ring-out routes are not in the public routing");
        let events = [(20, 60, false, 0.0), (30, 72, true, 0.7), (60, 72, false, 0.0)];
        let (same, all, tail) = render_both(&mut t, &mut r, 48000 * 5 / FRAMES, &events, 600)?;
        assert!(same, "{name}: the outgoing tail through G's Delay and level, the incoming sound through H's, as in separate instances");
        assert!(all > 1e-3, "{name}: audible");
        assert!(tail > 0.0, "{name}: G's Delay still echoing after both voices ended");
        quiet(&mut t)?;
        assert_eq!(ring_out_routes(&t), 0, "{name}: the ring-out routes go once the outgoing sound is discarded");
        let synth = t.node_id("synth").ok_or("no synth")?;
        assert!(t.sounds(synth)?.contexts.iter().all(|c| c.name != "Ring 0"), "{name}: the outgoing sound discarded");
        compare(&mut t, &h, "ring out: G -> H, then H as a fresh load", 3)?;
        // Back from H to G with a note held: H has no effects, so its tail goes straight to the outputs at H's level, and only
        // retiring its sound removes those routes. The reference plays H from the synth itself and opens G's copy.
        let gcopy = fx.ringing("g-copy", 0, &copy, true, 0.5, None)?;
        load(&mut r, &h)?;
        quiet(&mut r)?;
        quiet(&mut t)?;
        t.note(true, 60, 0.8, 0)?;
        r.note(true, 60, 0.8, 0)?;
        blocks(&mut t, FRAMES, 10)?;
        blocks(&mut r, FRAMES, 10)?;
        let (bt, br) = (load(&mut t, &g)?, load(&mut r, &gcopy)?);
        assert!(bt.beside && !br.beside, "{name}: back to G: H's synth given G's sound beside; the reference opens G's copy");
        assert_eq!(ring_out_routes(&t), 2, "{name}: H's held sound rings out straight to the outputs");
        assert!(ring_out_hidden(&mut t), "{name}: the ring-out routes to the outputs are not in the public routing");
        let (same, all, _) = render_both(&mut t, &mut r, 600, &events, 600)?;
        assert!(same && all > 1e-3, "{name}: H's dry tail at H's level, G's sound through G's Delay, as in separate instances");
        quiet(&mut t)?;
        assert_eq!(ring_out_routes(&t), 0, "{name}: the routes to the outputs go once H's sound is discarded");
    }
    Ok(())
}

/// Only one change's tail carries over: A (a dark synth sound, dry) -> B (the synth through a Delay) -> C with a key held. A's
/// tail fades out within the choke time without a click and is said and counted; B's goes on through B's Delay, C's sound as
/// in separate instances.
#[test]
fn only_one_changes_tail_carries_over() -> Res {
    let Some(fx) = fx("switch-older")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let copy = fx.copy("synth-copy", &fx.synth)?;
        let a = fx.ringing("older-a", 3, &fx.synth, false, 1.0, Some(0.0))?;
        let b = fx.ringing("older-b", 0, &fx.synth, true, 0.5, None)?;
        let c = fx.ringing("older-c", 2, &fx.synth, false, 0.8, None)?;
        let ccopy = fx.ringing("older-c-copy", 2, &copy, false, 0.8, None)?;
        let (mut t, mut r) = (session(FRAMES)?, session(FRAMES)?);
        load(&mut t, &a)?;
        quiet(&mut t)?;
        t.note(true, 60, 0.8, 0)?;
        blocks(&mut t, FRAMES, 10)?;
        assert!(load(&mut t, &b)?.beside, "{name}: A's synth given B's sound beside");
        load(&mut r, &b)?;
        blocks(&mut t, FRAMES, 5)?;
        blocks(&mut r, FRAMES, 5)?;
        t.note(true, 72, 0.7, 0)?;
        r.note(true, 72, 0.7, 0)?;
        // A's tail before the second change: t less r.
        let (mut last, mut peak, mut slope) = (0f32, 0f32, 0f32);
        for at in 0..10 {
            let (x, y) = (block(&mut t, FRAMES)?.0, block(&mut r, FRAMES)?.0);
            for (x, y) in x.iter().zip(&y) {
                let d = x - y;
                if at > 0 {
                    slope = slope.max((d - last).abs());
                }
                peak = peak.max(d.abs());
                last = d;
            }
        }
        assert!(peak > 0.01, "{name}: A's tail sounds before the second change: {peak}");
        let (wt, wr) = (load(&mut t, &c)?, load(&mut r, &ccopy)?);
        assert!(wt.beside && wr.loaded == 1, "{name}: B's synth given C's sound beside; the reference loads C's copy: {wt:?} {wr:?}");
        assert_eq!(ring_out_routes(&t), 4, "{name}: B's sound rings out into B's Delay, A's to the outputs");
        assert!(said(&t, "from two Performances ago faded out") && t.session_status().ring_out.choked_older == 1, "{name}: the notice says A's notes faded out, and session.status counts it");
        let choke = 144; // the SDK's choke fade, 3 ms at 48 kHz
        let (mut step, mut after, mut same, mut spent) = (0f32, 0f32, true, 0.0);
        for at in 0..600usize {
            for (when, key, on, v) in [(5, 72, false, 0.0), (10, 64, true, 0.7), (40, 64, false, 0.0)] {
                if at == when {
                    t.note(on, key, v, 0)?;
                    r.note(on, key, v, 0)?;
                }
            }
            if at == 3 {
                assert_eq!(ring_out_routes(&t), 2, "{name}: A's routes go once its sound has faded and is discarded");
            }
            let (x, y) = (block(&mut t, FRAMES)?, block(&mut r, FRAMES)?);
            for i in 0..FRAMES {
                let d = x.0[i] - y.0[i];
                if at * FRAMES + i <= choke {
                    step = step.max((d - last).abs());
                } else {
                    after = after.max(d.abs());
                    same = same && x.0[i] == y.0[i] && x.1[i] == y.1[i];
                }
                last = d;
            }
            spent += energy(&x.0);
        }
        println!("{name}: A's tail peak {peak:.4}, its largest step {slope:.5} before the second change, {step:.5} in the fade");
        assert!(after < 1e-6, "{name}: A's tail gone within the choke time: {after}");
        assert!(step < 1.5 * slope, "{name}: faded without a click: a step of {step} against {slope}");
        assert!(same, "{name}: B's tail through B's Delay and level, C's sound through C's, as in separate instances");
        assert!(spent > 1e-3, "{name}: audible");
        quiet(&mut t)?;
        assert_eq!(ring_out_routes(&t), 0, "{name}: the ring-out routes go once B's sound is discarded");
    }
    Ok(())
}

/// A note held by the pedal through a change, whatever the chains after the instrument are (the owner's rule: never a cut): A
/// the synth through an effect inserted after it, or sending to one on a bus, to B with the same synth and effect both taken
/// over (i), the same synth and another effect or none (ii), another synth (a copy, loaded afresh) and the same effect (iii).
/// The note keeps sounding 1.5 s, and once rung out B sounds as B opened fresh.
#[test]
fn a_pedaled_note_rings_on_whatever_the_chains_after_the_instrument_are() -> Res {
    let Some(fx) = fx("switch-pedal")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let copy = fx.copy("chain-synth", &fx.synth)?;
        let (delay, plain, none) = (Some(Effect { path: &fx.delay, id: "" }), Some(Effect { path: &fx.instrument, id: PLAIN }), None);
        let synth = fx.synth.as_str();
        let perf = |n: &str, synth: &str, insert, send, brightness, setting, pair, empty| fx.chained(&format!("chain-{n}"), synth, insert, send, brightness, setting, pair, empty);
        let a_empty = perf("a-empty", synth, plain, delay, 0.3, 0.6, false, true)?;
        let a_insert = perf("a-insert", synth, delay, none, 0.3, 0.3, false, false)?;
        let a_plain = perf("a-plain", synth, plain, none, 0.3, 0.6, false, false)?;
        let a_send = perf("a-send", synth, none, delay, 0.3, 0.3, false, false)?;
        let a_shared = perf("a-shared", synth, delay, delay, 0.3, 0.3, true, false)?;
        // (what, A, B, master)
        let cases: Vec<(&str, &String, String, bool)> = vec![
            ("insert (i): same synth, same Delay", &a_insert, perf("b-insert-same", synth, delay, none, 0.8, 0.5, false, false)?, false),
            ("insert (i): same synth, same plain effect", &a_plain, perf("b-plain-same", synth, plain, none, 0.8, 0.9, false, false)?, false),
            ("insert (ii): same synth, the plain effect", &a_insert, perf("b-insert-other", synth, plain, none, 0.8, 0.9, false, false)?, false),
            ("insert (ii): same synth, dry", &a_insert, perf("b-insert-dry", synth, none, none, 0.8, 0.5, false, false)?, false),
            ("insert (iii): another synth, same Delay", &a_insert, perf("b-insert-synth", &copy, delay, none, 0.8, 0.5, false, false)?, false),
            ("send (i): same synth, same Delay", &a_send, perf("b-send-same", synth, none, delay, 0.8, 0.5, false, false)?, false),
            ("send (ii): same synth, the plain effect", &a_send, perf("b-send-other", synth, none, plain, 0.8, 0.9, false, false)?, false),
            ("send (iii): another synth, same Delay", &a_send, perf("b-send-synth", &copy, none, delay, 0.8, 0.5, false, false)?, false),
            ("shared (i): two parts on one synth, same Delays", &a_shared, perf("b-shared-same", synth, delay, delay, 0.8, 0.5, true, false)?, false),
            ("shared (ii): two parts on one synth, the plain effect", &a_shared, perf("b-shared-other", synth, plain, plain, 0.8, 0.9, true, false)?, false),
            ("shared (iii): another synth, same Delays", &a_shared, perf("b-shared-synth", &copy, delay, delay, 0.8, 0.5, true, false)?, false),
            ("empty bus: a level-0 send, another synth", &a_empty, perf("b-empty-synth", &copy, none, delay, 0.8, 0.5, false, false)?, true),
            ("empty bus: a level-0 send, same synth", &a_empty, perf("b-empty-same", synth, plain, delay, 0.8, 0.9, false, false)?, true),
        ];
        for (what, a, b, master) in cases {
            // r stays on A, the same notes: the note as it sounds without a change.
            let (mut t, mut r) = (session(FRAMES)?, session(FRAMES)?);
            for s in [&mut t, &mut r] {
                load(s, a)?;
                quiet(s)?;
                s.controller(64, 127, 0)?;
                s.note(true, 60, 0.8, 0)?;
                blocks(s, FRAMES, 20)?;
                s.note(false, 60, 0.0, 0)?; // held by the pedal
            }
            if master {
                // The master lowered as the unit's switch test did (master.set, no graph.commit): heard at once, a live gain, in
                // both; with the level-0 send it only staged an edit.
                let (mut was, mut now) = (0.0, 0.0);
                for _ in 0..2 {
                    was += energy(&block(&mut t, FRAMES)?.0);
                    block(&mut r, FRAMES)?;
                }
                t.set_master(0.25, 0.0)?;
                r.set_master(0.25, 0.0)?;
                for _ in 0..2 {
                    now += energy(&block(&mut t, FRAMES)?.0);
                    block(&mut r, FRAMES)?;
                }
                assert!(now < 0.2 * was, "{name}, {what}: the master lowered is heard at once: {was}, then {now}");
            }
            load(&mut t, &b)?;
            let (mut late, mut late_a, mut dip) = (0.0, 0.0, f64::MAX);
            for i in 0..600 {
                let (e, ea) = (energy(&block(&mut t, FRAMES)?.0), energy(&block(&mut r, FRAMES)?.0));
                if i < 40 {
                    dip = dip.min(e / ea.max(1e-30));
                }
                if (550..560).contains(&i) {
                    late += e;
                    late_a += ea;
                }
            }
            assert!(dip > 0.1 && late > 0.1 * late_a, "{name}, {what}: the pedaled note rings on through the change: the least block {dip} of the note without it, 1.5 s on {late} against {late_a}");
            t.controller(64, 0, 0)?;
            gone(&mut t)?;
            quiet(&mut t)?;
            assert!(t.leaving().is_empty(), "{name}, {what}: A's nodes gone once rung out");
            compare(&mut t, &b, &format!("{what}: then B as a fresh load"), 3)?;
        }
    }
    Ok(())
}

/// A chord held by the pedal on the Basic Synth through a Delay (the C++ test's Sampler: the tone fixture does not hold on a
/// pedal, the synth does), switched to a Performance on another instrument plugin (a copy of the synth, a build of its own),
/// with and without the converter's level-0 send to an empty bus: it rings on (a second on, at least a tenth of what it does
/// without the change), A's instance is kept while it rings, takes no new notes, and goes once silent after the pedal lets go.
#[test]
fn a_pedaled_chord_rings_on_through_a_change_to_another_instrument_plugin() -> Res {
    let Some(fx) = fx("switch-other-instrument")? else { return Ok(()) };
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let copy = fx.copy("other-synth", &fx.synth)?;
        // B: a Basic Synth copy on the keys up to 40 alone.
        let b = {
            let file = fx.fresh("lower-saw");
            let mut s = session(FRAMES)?;
            let n = s.add("synth", &copy, "")?;
            let part = s.add_part("Saw", zone(0, 40), None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            s.commit()?;
            sound(&mut s, n, "Saw low", &[(1, 0.5)])?;
            blocks(&mut s, FRAMES, 2)?;
            s.save_performance(&file)?;
            file
        };
        for empty in [false, true] {
            let what = if empty { "a synth with a level-0 send to an empty bus" } else { "a synth" };
            let a = fx.chained("sampled", &fx.synth, Some(Effect { path: &fx.delay, id: "" }), None, 0.5, 0.3, false, empty)?;
            // t and w switch, t then striking a key A plays and B does not; r stays on A.
            let (mut t, mut w, mut r) = (session(FRAMES)?, session(FRAMES)?, session(FRAMES)?);
            for s in [&mut t, &mut w, &mut r] {
                load(s, &a)?;
                quiet(s)?;
                s.controller(64, 127, 0)?;
                for k in [48, 60, 64, 67] {
                    s.note(true, k, 0.8, 0)?;
                }
                blocks(s, FRAMES, 40)?;
                for k in [48, 60, 64, 67] {
                    s.note(false, k, 0.0, 0)?;
                }
                blocks(s, FRAMES, 10)?;
            }
            load(&mut t, &b)?;
            load(&mut w, &b)?;
            let (mut dip, mut late, mut late_a, mut same, mut kept) = (f64::MAX, 0.0, 0.0, true, 0);
            for i in 0..400 {
                if i == 20 {
                    t.note(true, 72, 0.8, 0)?;
                }
                if i == 60 {
                    t.note(false, 72, 0.0, 0)?;
                }
                let (x, y, z) = (block(&mut t, FRAMES)?, block(&mut w, FRAMES)?, block(&mut r, FRAMES)?);
                let (e, ea) = (energy(&x.0), energy(&z.0));
                if i < 40 {
                    dip = dip.min(e / ea.max(1e-30));
                }
                if i >= 370 {
                    late += e;
                    late_a += ea;
                }
                same = same && x == y;
                if i == 200 {
                    kept = t.leaving().len();
                }
            }
            assert!(dip > 0.1 && late > 0.1 * late_a, "{name}, {what}: the pedaled chord rings on: the least block {dip}, a second on {late} against {late_a}");
            assert!(kept > 0, "{name}, {what}: A's instance is kept while it rings");
            assert!(same, "{name}, {what}: A's instance takes no new notes (a key only A plays sounds nothing)");
            t.controller(64, 0, 0)?;
            gone(&mut t)?;
            assert!(t.leaving().is_empty(), "{name}, {what}: A's instance goes once silent after the pedal");
        }
    }
    fixture_env("OSCAIRN_SAMPLE_FIXTURE_TONE", None);
    Ok(())
}

/// A send raised from 0 while a note sounds (a level-0 send is left out of the routes, so raising it compiles it back): the
/// send comes in without a click, and the part's fader and the master still move live after, nothing staged. To a bus with
/// the Delay, and to the converter's empty bus (muted at a quarter level, so silent).
#[test]
fn a_send_raised_from_zero_comes_in_without_a_click() -> Res {
    let Some(fx) = fx("switch-send")? else { return Ok(()) };
    place("", 0);
    for empty_bus in [false, true] {
        let what = if empty_bus { "to an empty bus" } else { "to a bus with a Delay" };
        let (mut t, mut r) = (session(FRAMES)?, session(FRAMES)?);
        let (mut part, mut bus) = (0, 0);
        for s in [&mut t, &mut r] {
            let n = s.add("synth", &fx.synth, "")?;
            part = s.add_part("Part", PartInput::default(), None)?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            bus = s.add_part(if empty_bus { "Reverb (not built yet)" } else { "Bus" }, PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
            if empty_bus {
                s.set_part_level(bus, 0.25, true)?;
            } else {
                let d = s.add("delay", &fx.delay, "")?;
                s.insert_into_part(bus, 0, d, ChainPlace::default())?;
                s.commit()?;
                set(s, d, 1, 0.1)?;
                set(s, d, 2, 0.3)?;
                set(s, d, 3, 0.5)?;
            }
            s.set_send(part, bus, Some(0.0))?;
            s.commit()?;
            sound(s, n, "Soft", &[(1, 0.2)])?;
            quiet(s)?;
            s.note(true, 48, 0.8, 0)?;
            blocks(s, FRAMES, 40)?;
        }
        let (mut step, mut steady, mut prev, mut prev_r, mut after) = (0f32, 0f32, 0f32, 0f32, 0.0);
        for i in 0..80 {
            if i == 40 {
                t.set_send(part, bus, Some(0.5))?;
                t.commit()?;
            }
            let (x, y) = (block(&mut t, FRAMES)?.0, block(&mut r, FRAMES)?.0);
            for f in 0..FRAMES {
                // The send's own sound, t less r: its largest step as it comes in against the note's own largest step.
                let d = x[f] - y[f];
                if (40..44).contains(&i) {
                    step = step.max((d - prev).abs());
                }
                if i < 40 {
                    steady = steady.max((y[f] - prev_r).abs());
                }
                prev = d;
                prev_r = y[f];
            }
            if i >= 60 {
                after += energy(&x);
            }
        }
        assert!(step <= steady, "send raised from 0, {what}: no click as it comes in: a step of {step} against the note's {steady}");
        assert!(after > 0.0, "send raised from 0, {what}: the note still sounds");
        // To an empty bus that plays where the part does, the raised send and the part's fader are two routes, each live.
        let (mut was, mut now) = (0.0, 0.0);
        for _ in 0..2 {
            was += energy(&block(&mut t, FRAMES)?.0);
        }
        t.set_part_level(part, 0.25, false)?;
        for _ in 0..2 {
            now += energy(&block(&mut t, FRAMES)?.0);
        }
        assert!(now < 0.2 * was && !t.staged(), "send raised from 0, {what}: the part's fader lowered is heard at once, nothing staged: {was}, then {now}");
        t.set_master(0.25, 0.0)?;
        was = now;
        now = 0.0;
        for _ in 0..2 {
            now += energy(&block(&mut t, FRAMES)?.0);
        }
        assert!(now < 0.2 * was && !t.staged(), "send raised from 0, {what}: the master lowered is heard at once, nothing staged: {was}, then {now}");
    }
    Ok(())
}

/// Master and part faders are live gains whatever the wiring (the owner's "# Organ", graph.get staged after master.set: its
/// parts send to the converter's empty bus at 0.0003 and 0.00025). A part sending to that empty bus (muted at a quarter level)
/// at 0.0003, at 0, or not at all, and the bus unmuted or not: master.set and the part's level heard in the next block with no
/// graph.commit, nothing staged; and the level heard then is the level a fresh load of the same mix gives.
#[test]
fn master_and_part_faders_are_live_gains_whatever_the_wiring() -> Res {
    let Some(fx) = fx("switch-live-gains")? else { return Ok(()) };
    place("", 0);
    for send in [Some(0.0003), Some(0.0), None] {
        for unmuted in [false, true] {
            let what = format!("{} {}", send.map_or("no send".to_owned(), |v| if v > 0.0 { "a 0.0003 send".to_owned() } else { "a level-0 send".to_owned() }), if unmuted { "to an empty bus playing" } else { "to a muted empty bus" });
            let file = fx.fresh("live");
            let part;
            {
                let mut s = session(FRAMES)?;
                let n = s.add("synth", &fx.synth, "")?;
                part = s.add_part("Organ", PartInput::default(), None)?;
                s.insert_into_part(part, 0, n, ChainPlace::default())?;
                let bus = s.add_part("Reverb (type 01 21, not built yet)", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
                s.set_part_level(bus, 0.25, !unmuted)?;
                if let Some(v) = send {
                    s.set_send(part, bus, Some(v))?;
                }
                s.set_part_level(part, 0.86, false)?;
                s.set_master(0.497, 0.0)?;
                s.commit()?;
                sound(&mut s, n, "Organ", &[(1, 0.5)])?;
                blocks(&mut s, FRAMES, 2)?;
                s.save_performance(&file)?;
            }
            // t moves its levels; u, the same opened alike, does not: their energies' ratio, block for block, is the change.
            let (mut t, mut u) = (session(FRAMES)?, session(FRAMES)?);
            for s in [&mut t, &mut u] {
                load(s, &file)?;
                quiet(s)?;
                s.note(true, 48, 0.8, 0)?;
                blocks(s, FRAMES, 40)?;
            }
            assert!(!t.staged(), "{what}: nothing staged as it opens");
            let ratio = |t: &mut Rig, u: &mut Rig| -> Res<f64> {
                let (mut mine, mut still) = (0.0, 0.0);
                for i in 0..4 {
                    let (a, c) = (energy(&block(t, FRAMES)?.0), energy(&block(u, FRAMES)?.0));
                    if i >= 2 {
                        mine += a;
                        still += c;
                    }
                }
                Ok(mine / still)
            };
            let before = ratio(&mut t, &mut u)?;
            t.set_master(0.12, 0.0)?;
            let master = ratio(&mut t, &mut u)? / before;
            t.set_part_level(part, 0.43, false)?;
            let both = ratio(&mut t, &mut u)? / before;
            // Energies: the gains squared, .12/.497, then also .43/.86 (the send, the bus's level and the part's sum scale with the fader).
            let m = (0.12f64 / 0.497).powi(2);
            assert!((master / m - 1.0).abs() < 1e-3 && (both / (m * 0.25) - 1.0).abs() < 1e-3 && !t.staged(), "{what}: master.set and the part's level heard in the next block, no graph.commit, nothing staged: {}, {}", master / m, both / (m * 0.25));
            // The level then, against a fresh load of the mix with these levels: equal within float rounding.
            let moved = fx.fresh("live-moved");
            t.commit()?;
            t.save_performance(&moved)?;
            let mut r = session(FRAMES)?;
            load(&mut r, &moved)?;
            quiet(&mut r)?;
            r.note(true, 48, 0.8, 0)?;
            blocks(&mut r, FRAMES, 52)?; // as many blocks after the note as t has played
            let (mut mine, mut fresh) = (0.0, 0.0);
            for _ in 0..2 {
                mine += energy(&block(&mut t, FRAMES)?.0);
                fresh += energy(&block(&mut r, FRAMES)?.0);
            }
            assert!((mine - fresh).abs() <= 1e-6 * fresh, "{what}: the level heard is a fresh load's: {mine} against {fresh}");
        }
    }
    Ok(())
}

/// The ring-out fit rule (RFC 0021): a change rings out when the incoming Performance and the outgoing one, priced by what
/// still sounds, fit as one Performance does: their total within the budget on every audio core, each chain within one block's.
/// Two that fit the audio cores together, not one block's budget, ring out: a held note goes on through its Delay.
#[test]
fn two_performances_that_fit_the_audio_cores_together_ring_out() -> Res {
    let Some(fx) = fx("switch-fit")? else { return Ok(()) };
    place("", 0);
    let (g1, g2) = (fx.ringing("fit-a", 0, &fx.synth, true, 0.5, None)?, fx.ringing("fit-b", 1, &fx.synth, true, 0.5, None)?);
    let (mut t, mut r) = (session(FRAMES)?, session(FRAMES)?);
    for s in [&mut t, &mut r] {
        load(s, &g1)?;
        quiet(s)?;
        s.controller(64, 127, 0)?;
        s.note(true, 60, 0.8, 0)?;
        blocks(s, FRAMES, 20)?;
        s.note(false, 60, 0.0, 0)?;
    }
    t.set_budget(level(64.0))?;
    t.forget_measurements();
    let (open, next) = (t.estimate("")?, t.estimate(&g2)?);
    let cores = f64::from(next.cores);
    assert!(next.cores >= 2, "the fixture's three audio cores: {}", next.cores);
    // A budget both fit together on the audio cores, not in one block.
    let budget = next.longest.max((open.cpu + next.cpu) / cores) * 1.1;
    assert!(open.cpu + next.cpu > budget, "the two together are past one block's budget");
    t.set_budget(level(budget))?;
    t.forget_measurements();
    let e = t.estimate(&g2)?;
    assert!(e.seamless && !e.fades, "two Performances that fit the audio cores together ring out: {e:?}");
    let routes = ring_out_routes(&t);
    load(&mut t, &g2)?;
    let mut dip = f64::MAX;
    for _ in 0..40 {
        let (a, b) = (energy(&block(&mut t, FRAMES)?.0), energy(&block(&mut r, FRAMES)?.0));
        dip = dip.min(a / b.max(1e-30));
    }
    assert!(ring_out_routes(&t) > routes && dip > 0.1, "the held note rings on through its Delay: {dip}");
    t.set_budget(Budget::default())?;
    Ok(())
}

/// Past the audio cores in CPU, with the memory there: the change no longer cuts. The last Performance is carried over and its
/// tail fades out in 150 ms (no step past a twentieth of the note's level), then its plugins go, said in a notice. A: twice as
/// many plain instruments as audio cores, each holding a note; B: a synth through a Delay. With `stall`, the control thread
/// ticks once in the fade and next well past its end (held up): the gain still ramps to 0 across a block before A's plugins go,
/// not a cut from where the last tick left it. One audio core: with three, the incoming synth's chain sets the per-block budget.
#[test]
fn past_the_audio_cores_the_tail_fades_out_without_a_click() -> Res {
    let Some(fx) = fx("switch-fade")? else { return Ok(()) };
    place("", 0);
    fixture_env("OSCAIRN_AUDIO_CORES", Some("1"));
    for stall in [false, true] {
        let how = if stall { "fade, the control thread held up" } else { "fade" };
        let cores = session(FRAMES)?.estimate("")?.cores;
        assert!(2 * cores <= 42, "{how}: {cores} audio cores, more parts than the fixture's keyboard holds");
        let (heavy, light) = (fx.many("fade-a", 0, (2 * cores) as u8)?, fx.ringing("fade-b", 1, &fx.synth, true, 0.5, None)?);
        let mut t = session(FRAMES)?;
        load(&mut t, &heavy)?;
        quiet(&mut t)?;
        // A key held on every instrument: none of them is silent, so none goes first (issue 330), and beside even one it does not fit.
        t.controller(64, 127, 0)?;
        for i in 0..2 * cores {
            t.note(true, (3 * i + 1) as i32, 0.8, 0)?;
        }
        blocks(&mut t, FRAMES, 20)?;
        t.set_budget(level(64.0))?;
        t.forget_measurements();
        let (open, next) = (t.estimate("")?, t.estimate(&light)?);
        let budget = next.longest.max(next.cpu / f64::from(cores)) * 1.05; // B alone fits; with A's total, not
        assert!(open.cpu + next.cpu > budget * f64::from(cores), "{how}: the two together are past the audio cores");
        t.set_budget(level(budget))?;
        t.forget_measurements();
        let e = t.estimate(&light)?;
        assert!(e.fits && !e.seamless && e.fades, "{how}: B fits alone, not with A ringing out, and the memory is there: it fades: {e:?}");
        let (mut last, mut before, mut step, mut after) = (0f32, 0f32, 0f32, 0f32);
        for _ in 0..10 {
            for v in block(&mut t, FRAMES)?.0 {
                before = before.max(v.abs());
                last = v;
            }
        }
        load(&mut t, &light)?;
        assert!(said(&t, "faded out in 150 ms"), "{how}: the notice says the last Performance's notes faded out");
        let r = t.session_status().ring_out;
        assert!(r.faded == 1 && r.cut == 0, "{how}: session.status counts the fade: {r:?}");
        let fade_blocks = (0.15 * 48000.0) as usize / FRAMES;
        let mut early = 0.0;
        // The control thread's tick as on a device, every 20 ms (8 blocks of 128): the fade's steps that far apart, each ramped across a block.
        let tick = if stall { fade_blocks + 10 } else { (0.02 * 48000.0) as usize / FRAMES };
        let quiet_from = if stall { fade_blocks + 12 } else { fade_blocks + 2 * tick + 2 };
        for i in 0..fade_blocks + 60 {
            if i % tick == 0 {
                t.service()?;
            }
            let (mut l, mut rr) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
            t.audio.process(&[l.as_mut_ptr(), rr.as_mut_ptr()], FRAMES as u32);
            for v in l {
                step = step.max((v - last).abs());
                last = v;
                if i < 5 {
                    early += f64::from(v) * f64::from(v);
                }
                if i > quiet_from {
                    after = after.max(v.abs());
                }
            }
        }
        assert!(early > 0.0, "{how}: the tail still sounds as the fade begins (no cut)");
        assert!(before > 0.0 && step <= 0.05 * before, "{how}: no click, a step of {step} against the level {before}");
        assert!(after == 0.0, "{how}: silent after the fade: {after}");
        blocks(&mut t, FRAMES, 4)?;
        assert!(t.leaving().is_empty(), "{how}: A's plugins gone once faded");
        let r = t.session_status().ring_out;
        assert!(r.fade_ended > 0 && r.limit_ended == 0, "{how}: session.status counts what the fade's end took: {r:?}");
        for i in 0..2 * cores {
            t.note(false, (3 * i + 1) as i32, 0.0, 0)?;
        }
        t.controller(64, 0, 0)?;
        t.set_budget(Budget::default())?;
        compare(&mut t, &light, &format!("{how}: then B as a fresh load"), 3)?;
    }
    fixture_env("OSCAIRN_AUDIO_CORES", Some("3"));
    Ok(())
}

/// A panic while edits are staged is taken then: kept for the next tick without them, it ended the tail of a change made since
/// (the change publishes, so unstages), silently. A: a synth through a Delay; panic with a key staged; a pedaled note; the
/// change to B: the note rings on.
#[test]
fn a_panic_with_edits_staged_ends_no_later_changes_tail() -> Res {
    let Some(fx) = fx("switch-staged-panic")? else { return Ok(()) };
    place("", 0);
    let (g1, g2) = (fx.ringing("staged-a", 0, &fx.synth, true, 0.5, None)?, fx.ringing("staged-b", 1, &fx.synth, true, 0.5, None)?);
    let mut t = session(FRAMES)?;
    load(&mut t, &g1)?;
    quiet(&mut t)?;
    t.set_key(oscairn_control::session::MusicalKey { root: 2, scale: 0xAB5 })?; // staged, not committed
    t.all_notes_off();
    blocks(&mut t, FRAMES, 10)?;
    t.controller(64, 127, 0)?;
    t.note(true, 60, 0.8, 0)?;
    blocks(&mut t, FRAMES, 20)?;
    t.note(false, 60, 0.0, 0)?;
    load(&mut t, &g2)?;
    let mut late = 0.0;
    for i in 0..60 {
        let x = block(&mut t, FRAMES)?.0;
        if i >= 50 {
            late += energy(&x);
        }
    }
    let ended = t.session_status().ring_out.panic_ended;
    assert!(late > 0.0 && !t.leaving().is_empty() && ended == 0, "a panic with edits staged ends no later change's tail: {late}, {} ringing, {ended} ended", t.leaving().len());
    t.controller(64, 0, 0)?;
    Ok(())
}
