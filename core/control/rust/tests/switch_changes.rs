// SPDX-License-Identifier: AGPL-3.0-or-later
//! performance_switch.cpp's counts and sample comparisons on the Rust Session: what a change between Performances takes over,
//! keeps, loads and leaves ringing, and that a Session which switched sounds, sample for sample, as one that opened the
//! file fresh. Rendering here is the test's own, block by block (no audio thread), so no block is ever lost.
//! The Performances are those of the C++ test: four parts (two Basic Synths on one instance, two plain instruments), each
//! through a Delay of its own, and a second one of the same plugins.
mod common;
use common::*;
use oscairn_control::session::{Budget, ChainPlace, NoteZone, PartInput};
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
    fn ringing(&self, name: &str, variant: u32, synth: &str, delay: bool, level: f64) -> Res<String> {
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
        sound(&mut s, n, &format!("Ring {variant}"), &[(1, 0.4 + 0.3 * v), (4, f64::from(variant % 3))])?;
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
        s.set_budget(cut.clone())?;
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
        let again = fx.ringing("again", 0, &fx.synth, true, 0.5)?;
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
