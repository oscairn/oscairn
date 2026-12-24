// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! parts.cpp's budget and memory checks on the Rust Session that no other test makes: what a budget lets in and why it refuses, a
//! plugin rebuilt in place measured anew, a plugin's memory guess before it is measured, declared memory (RFC 0025) held to the room
//! left, and the memory classes (committed, opportunistic, reserved) with apps launched beside a Performance. The memory fixture's
//! sound is its gain: 1 MiB shared and its gain times 16 MiB. Its own test binary: the environment and the data folder are the
//! process's.
mod common;
use common::*;
use oscairn_control::session::{AppMemory, Budget, ChainPlace, PartInput, GRAPH_OUTPUT};
use oscairn_package::write::bundle_digest;
use std::path::Path;

const GAIN: u32 = 7;
const SYNTH: &str = "org.kick.test.synth";
const MEMORY: &str = "org.kick.test.memory";
const MIB: u64 = 1 << 20;

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}
fn cpu(cpu: f64, memory: u64) -> Budget {
    Budget { cpu, memory, ..Budget::default() }
}
/// A node in a part of its own.
fn part(s: &mut Rig, name: &str, plugin: &str, id: &str, input: PartInput) -> Res<(u32, u32)> {
    let node = s.add(name, plugin, id)?;
    let part = s.add_part(name, input, None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    Ok((node, part))
}
fn nodes(s: &Rig) -> usize {
    s.graph().nodes().count()
}
fn read(file: &Path) -> Res<String> {
    std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))
}
fn data_home(path: &Path) -> Res {
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_DATA_HOME", path);
    Ok(())
}

// A budget: with none, everything fits; a plugin not yet measured counts at the default and never refuses on its CPU guess, but its
// memory guess counts, said to be one; a plugin, a Sound or a Performance over the budget is refused, saying what; a held note splits
// a measurement into its cost per voice, and a part with no note limit counts at the busiest block seen.
#[test]
fn a_budget_refuses_what_does_not_fit_and_says_what() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("limits-budget")?;
    place("", 0);
    let own = home.0.join("home");
    let one = home.path("budget-one");
    {
        let mut s = session(FRAMES)?;
        let e = s.estimate("")?;
        assert!(e.fits && e.budget.cpu == 0.0, "with no budget, everything fits");
        s.set_budget(cpu(0.9, 0))?;
        let (_, seat) = part(&mut s, "a", &fixture, SYNTH, PartInput::default())?;
        let e = s.estimate("")?;
        assert!(e.plugins.len() == 1 && !e.plugins[0].measured && near(e.cpu, 0.02), "a plugin not yet measured counts at the default: {}", e.cpu);
        s.set_budget(cpu(1e-9, 0))?;
        let e = s.estimate("")?;
        assert!(e.fits && e.uncertain, "a plugin not yet measured never refuses: it opens, said uncertain, where its guess alone would pass the budget");
        // Its memory guess still counts: past the memory budget it is refused, and the refusal says the figure is a guess.
        s.set_budget(cpu(0.9, MIB))?;
        let e = s.estimate("")?;
        assert!(!e.fits && !e.uncertain, "a plugin not yet measured is refused where its memory guess passes the memory budget");
        let why = s.add("b", &fixture, SYNTH).err().ok_or("adding past the memory budget is refused")?;
        assert!(why.contains("MiB of it a guess for plugins not yet measured"), "the refusal says the memory is a guess: {why}");
        s.set_budget(cpu(0.9, 0))?;
        s.note(true, 60, 1.0, 0)?;
        blocks(&mut s, FRAMES, 64)?;
        let e = s.estimate("")?;
        assert!(e.plugins[0].measured && e.plugins[0].plugin == SYNTH, "measured while it plays");
        s.note(false, 60, 0.0, 0)?;
        block(&mut s, FRAMES)?;
        s.save_performance(&one)?;
        let lead = s.save_part_as_sound(seat, "Lead", false)?.id;
        // Over the budget: refused, unloaded again, saying what.
        s.set_budget(cpu(1e-9, 0))?;
        let why = s.add("b", &fixture, SYNTH).err().unwrap_or_default();
        assert!(why.contains("of the audio time") && nodes(&s) == 1, "a plugin over the budget refused: {why}");
        let why = s.load_sound(seat, &lead).err().unwrap_or_default();
        assert!(
            why.contains("of the audio time") && nodes(&s) == 1 && s.session_status().failures.is_empty(),
            "a Sound over the budget refused, not opened with a stand-in: {why}"
        );
        let why = s.load_performance(&one, false).err().unwrap_or_default();
        assert!(why.contains("of the audio time"), "a Performance over the budget refused: {why}");
    }
    let text = read(&own.join("measurements.json")).map_err(|e| format!("measurements kept in the data folder: {e}"))?;
    assert!(text.contains(r#""voice":"#) && text.contains(r#""voices":1"#), "its cost per voice measured while a note sounded: {text}");
    {
        // At rest plus per voice, for as many notes as the part may play; no limit, the busiest block.
        let voices = home.0.join("budget-voices");
        data_home(&voices)?;
        let at = text.find(r#""plugins":{""#).ok_or("no plugins")? + 12;
        let key = &text[at..at + text[at..].find('"').ok_or("no key")?];
        std::fs::write(
            voices.join("measurements.json"),
            format!(r#"{{"version":6,"plugins":{{"{key}":{{"cpu":0.3,"rest":0.05,"voice":0.01,"voices":3,"memory":1000,"samples":10000}}}}}}"#),
        )
        .map_err(|e| e.to_string())?;
        let mut v = session(FRAMES)?;
        v.set_budget(cpu(0.9, 0))?;
        let limited = PartInput { max_notes: 4, ..PartInput::default() };
        let (_, seat) = part(&mut v, "a", &fixture, SYNTH, limited.clone())?;
        let cost = v.estimate("")?.cpu;
        assert!(near(cost, 0.05 + 0.01 * 4.0), "at rest plus four voices: {cost}");
        v.set_part_input(seat, PartInput::default())?;
        v.commit()?;
        let cost = v.estimate("")?.cpu;
        assert!(near(cost, 0.3), "with no limit, the busiest block seen: {cost}");
        v.set_part_input(seat, limited)?;
        v.commit()?;
        let saved = home.path("budget-limited");
        v.save_performance(&saved)?;
        let cost = v.estimate(&saved)?.cpu;
        assert!(near(cost, 0.09), "and from a saved Performance's parts: {cost}");
        data_home(&own)?;
    }
    let mut t = session(FRAMES)?;
    t.set_budget(cpu(0.9, 0))?;
    assert!(t.estimate(&one)?.plugins[0].measured, "and known to the next session before it loads");
    Ok(())
}

// Seamless only when both fit as one Performance does, on one audio core here (OSCAIRN_AUDIO_CORES): a fresh device, every plugin at
// the default (.02). Past the CPU with the memory there, the last one's tail fades out; past the memory, the change is a cut.
#[test]
fn past_the_memory_a_change_neither_fades_nor_is_prepared() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("limits-seamless")?;
    place("", 0);
    std::env::set_var("OSCAIRN_AUDIO_CORES", "1");
    let one = home.path("budget-one");
    {
        let mut s = session(FRAMES)?;
        part(&mut s, "a", &fixture, SYNTH, PartInput::default())?;
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&one)?;
    }
    data_home(&home.0.join("budget-fresh"))?;
    let mut u = session(FRAMES)?;
    u.set_budget(cpu(0.03, 0))?;
    // Its instrument's gain moved after each open: an instance changed since, which a change to the same Performance does not keep as it is.
    let edit = |u: &mut Rig| -> Res {
        let n = node(u, "a")?;
        let was = u.parameter(n, GAIN)?;
        u.set_parameter(n, GAIN, if was > 0.5 { 0.4 } else { 0.6 }).map(|_| ())
    };
    u.load_performance(&one, false)?;
    edit(&mut u)?;
    let e = u.estimate(&one)?;
    assert!(e.fits && !e.seamless && e.fades, "it fits alone, not beside itself in CPU, with the memory there: it fades: {e:?}");
    assert!(u.prepare_performance(&one)?, "so it is prepared ahead beside it");
    u.load_performance(&one, false)?;
    edit(&mut u)?;
    assert_eq!(u.leaving().len(), 1, "and the last one is carried over, fading");
    blocks(&mut u, FRAMES, (48000.0 * 0.2 / FRAMES as f64) as usize)?;
    assert!(u.leaving().is_empty(), "and gone once faded");
    let open = u.estimate("")?.memory;
    u.set_budget(cpu(0.05, open + e.memory - 1))?;
    let e = u.estimate(&one)?;
    assert!(e.fits && !e.seamless && !e.fades, "past the memory beside itself: no fade: {e:?}");
    assert!(!u.prepare_performance(&one)?, "nor is it prepared ahead beside it");
    u.load_performance(&one, false)?;
    edit(&mut u)?;
    assert!(u.leaving().is_empty(), "so the change is a cut");
    u.set_budget(cpu(0.05, 0))?;
    assert!(u.prepare_performance(&one)?, "with room for both, it is prepared ahead");
    u.load_performance(&one, false)?;
    assert_eq!(u.leaving().len(), 1, "and rings out");
    Ok(())
}

// A build changed without a new version is measured again: measurements are kept by the digest of the build's files.
#[test]
fn a_plugin_rebuilt_in_place_is_measured_anew() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("limits-rebuilt")?;
    place("", 0);
    let plugin = home.0.join("rebuilt.clap");
    std::fs::copy(&fixture, &plugin).map_err(|e| e.to_string())?;
    let plugin = plugin.to_string_lossy().into_owned();
    let measured = || -> Res<(bool, bool)> {
        let mut s = session(FRAMES)?;
        s.set_budget(cpu(0.9, 0))?;
        part(&mut s, "a", &plugin, SYNTH, PartInput::default())?;
        let before = s.estimate("")?.plugins[0].measured; // whether it was measured before it played, and after
        s.note(true, 60, 1.0, 0)?;
        blocks(&mut s, FRAMES, 64)?;
        s.note(false, 60, 0.0, 0)?;
        block(&mut s, FRAMES)?;
        Ok((before, s.estimate("")?.plugins[0].measured))
    };
    assert_eq!(measured()?, (false, true), "a new build is measured while it plays");
    assert!(measured()?.0, "and known to the next session");
    // Rebuilt in place, its version unchanged: a new file, as a linker writes one.
    let next = home.0.join("rebuilt.next");
    std::fs::copy(&fixture, &next).map_err(|e| e.to_string())?;
    std::fs::OpenOptions::new().append(true).open(&next).and_then(|mut f| std::io::Write::write_all(&mut f, b"rebuilt")).map_err(|e| e.to_string())?;
    std::fs::rename(&next, &plugin).map_err(|e| e.to_string())?;
    assert!(!measured()?.0, "rebuilt with the same version, it is measured anew");
    Ok(())
}

/// The measurements file `plugins` as the key of a build of `fixture` declaring each `(bytes, memory)`.
fn declarations(fixture: &str, file: &Path, modes: &[(u64, u64)]) -> Res {
    let build = format!("{MEMORY}@1 {}#", bundle_digest(Path::new(fixture)).map_err(|e| e.to_string())?);
    let all: Vec<String> =
        modes.iter().map(|(declared, memory)| format!(r#""{build}{declared}":{{"cpu":0.001,"rest":0.001,"voice":0,"voices":0,"memory":{memory}}}"#)).collect();
    std::fs::write(file, format!(r#"{{"version":6,"plugins":{{{}}}}}"#, all.join(","))).map_err(|e| e.to_string())
}

// A plugin's memory guess before it is measured, which admission counts: the worker's floor (8 MiB) and its build's code where it says
// nothing; what it declared when it last played here, for a Performance not open.
#[test]
fn an_unmeasured_plugins_memory_is_a_guess_from_its_code_or_its_declaration() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("limits-guess")?;
    place("", 0);
    let code = if Path::new(&fixture).is_dir() {
        let mut total = 0;
        let mut folders = vec![Path::new(&fixture).to_path_buf()];
        while let Some(folder) = folders.pop() {
            for f in std::fs::read_dir(&folder).map_err(|e| e.to_string())?.flatten() {
                let path = f.path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.parent().and_then(Path::file_name).is_some_and(|n| n == "MacOS") {
                    total += f.metadata().map_err(|e| e.to_string())?.len();
                }
            }
        }
        total
    } else {
        std::fs::metadata(&fixture).map_err(|e| e.to_string())?.len()
    };
    let saved = home.path("guess-m");
    {
        let mut s = session(FRAMES)?;
        s.set_budget(cpu(0.9, 0))?;
        let (a, _) = part(&mut s, "a", &fixture, SYNTH, PartInput::default())?;
        let g = s.estimate("")?;
        assert!(
            g.plugins.len() == 1 && !g.plugins[0].measured && code > 0 && g.memory == 8 * MIB + code,
            "a plugin saying nothing counts the worker's floor and its code: {} for {code} bytes",
            g.memory
        );
        // The memory effect declares 1 MiB and its gain times 16 (9 MiB at .5): measured as it plays, its declaration kept.
        s.remove(a, false)?;
        s.commit()?;
        let (m, _) = part(&mut s, "m", &fixture, MEMORY, PartInput::default())?;
        s.set_parameter(m, GAIN, 0.5)?;
        s.note(true, 60, 1.0, 0)?;
        blocks(&mut s, FRAMES, 64)?;
        s.note(false, 60, 0.0, 0)?;
        s.save_performance(&saved)?;
    } // the measurements saved
    let mut t = session(FRAMES)?;
    t.set_budget(cpu(0.9, 0))?;
    let g = t.estimate(&saved)?;
    assert!(
        g.plugins.len() == 1 && g.memory == 9 * MIB,
        "a Performance not open counts what its plugin declared when it last played here: {} MiB",
        g.memory >> 20
    );
    Ok(())
}

// Declared memory (RFC 0025, oscairn.memory): the memory effect declares 1 MiB shared and its gain times 16 MiB per context (9 MiB at
// its default .5). Measurements are kept per declaration; admission counts the larger of the declaration and the measurement; a plugin
// or a saved state declaring more than the budget leaves is refused before it activates; effect contexts count their own bytes.
#[test]
fn declared_memory_is_held_to_the_room_left() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("limits-declared")?;
    place("", 0);
    let own = home.0.join("home");
    // Two modes measured: the default (9 MiB declared) at 10 MiB, a big one (17 MiB declared) at 100.
    declarations(&fixture, &own.join("measurements.json"), &[(9 * MIB, 10 * MIB), (17 * MIB, 100 * MIB)])?;
    let loud = home.path("memory-loud");
    {
        let mut s = session(FRAMES)?;
        s.set_budget(cpu(0.9, 20 * MIB))?;
        let a = s.add("a", &fixture, MEMORY)?;
        let e = s.estimate("")?;
        assert!(
            e.plugins.len() == 1 && e.plugins[0].measured && e.memory == 10 * MIB,
            "the default mode counts at its own measurement, not the big mode's: {} MiB",
            e.memory >> 20
        );
        // A second at 9 MiB declared fits beside it (10 left); a third has 1 MiB left and is refused before it activates.
        s.set_budget(cpu(0.9, 21 * MIB))?;
        let b = s.add("b", &fixture, MEMORY)?;
        let why = s.add("c", &fixture, MEMORY).err().unwrap_or_default();
        assert!(
            why.contains("9 MiB of memory where 1 MiB is left") && nodes(&s) == 2,
            "a plugin declaring more than the budget leaves is refused before it activates: {why}"
        );
        // Saved louder: its state declares 13 MiB.
        s.remove(b, false)?;
        s.commit()?;
        s.set_parameter(a, GAIN, 0.75)?;
        blocks(&mut s, FRAMES, 4)?;
        s.save_performance(&loud)?;
    }
    {
        // Not open, it counts at the most its declarations were measured at.
        let mut t = session(FRAMES)?;
        t.set_budget(cpu(0.9, 200 * MIB))?;
        assert_eq!(t.estimate(&loud)?.memory, 100 * MIB, "a Performance not open counts the build at its largest measurement");
    }
    {
        // Only the default mode measured: the saved Performance's estimate fits a 12 MiB budget, but its state declares 13 MiB, refused
        // when the state loads, before activating with it.
        let other = home.0.join("memory-default");
        data_home(&other)?;
        declarations(&fixture, &other.join("measurements.json"), &[(9 * MIB, 9 * MIB)])?;
        let mut u = session(FRAMES)?;
        u.set_budget(cpu(0.9, 12 * MIB))?;
        assert!(u.estimate(&loud)?.fits, "its estimate, from the default mode's measurement, fits");
        let why = u.load_performance(&loud, false).err().unwrap_or_default();
        assert!(
            why.contains("13 MiB of memory where 12 MiB is left") && nodes(&u) == 0,
            "a saved state declaring more than the budget is refused before it activates: {why}"
        );
        u.set_budget(cpu(0.9, 13 * MIB))?;
        u.load_performance(&loud, false)?;
        let e = u.estimate("")?;
        assert!(e.memory == 13 * MIB && !e.plugins[0].measured, "with room it opens, counting at its declaration until measured in this mode: {}", e.memory);
    }
    {
        // Effect contexts without oscairn.memory: the engine counts its shared and context bytes, each further context its context bytes.
        data_home(&home.0.join("memory-fresh"))?;
        let mut v = session(FRAMES)?;
        v.set_budget(cpu(0.9, 512 * MIB))?;
        let d = v.add("d", &delay, "org.oscairn.delay")?;
        let d2 = v.add_effect_context("d2", d)?;
        let r = v.effect_resources(d2)?.ok_or("no resources")?;
        let e = v.estimate("")?;
        let cost = |name: &str| e.plugins.iter().find(|c| c.name == name).map_or(0, |c| c.memory);
        assert!(
            cost("d") == r.shared_bytes + r.context_bytes && cost("d2") == r.context_bytes && e.memory == r.shared_bytes + 2 * r.context_bytes,
            "effect contexts counted from their resources: {}, {}",
            cost("d"),
            cost("d2")
        );
    }
    {
        // An effect context made while memory is tight is held to the room left then only while it is made: with memory freed since, the
        // restart it asks for into its bigger mode (.95: 15.2 MiB a context) is admitted, not refused at the 12 MiB once left.
        data_home(&home.0.join("memory-tight"))?;
        fixture_env("KICK_FIXTURE_MEMORY_CONTEXTS", Some("1"));
        let ran = (|| -> Res {
            let mut w = session(FRAMES)?;
            w.set_budget(cpu(0.9, 30 * MIB))?;
            let engine = w.add("engine", &fixture, MEMORY)?;
            let filler = w.add("filler", &fixture, MEMORY)?; // 9 MiB each
            let context = w.add_effect_context("context", engine)?; // 8 MiB of the 12 left
            w.connect_audio(context, GRAPH_OUTPUT)?;
            w.remove(filler, false)?;
            w.commit()?; // 21 MiB left beside the engine
            w.set_parameter(context, GAIN, 0.95)?;
            blocks(&mut w, FRAMES, 8)?;
            let r = w.effect_resources(context)?;
            assert!(
                r.as_ref().is_some_and(|r| r.context_bytes == (0.95 * (16 * MIB) as f64) as u64),
                "a context's restart is held to the memory left now, not when it was made: {:?} bytes a context",
                r.map(|r| r.context_bytes)
            );
            Ok(())
        })();
        fixture_env("KICK_FIXTURE_MEMORY_CONTEXTS", None);
        ran?;
    }
    Ok(())
}

// Memory classes (RFC 0025), simulated with the memory effect: reserved (the system, running and always-available apps), committed
// (the open Performance, what rings out, the prepared next entry) and opportunistic (a next entry prepared to cut): memory filled with
// opportunistic data, every app opened up to the floor, a committed Performance loaded; nothing refused that fits, nothing committed let
// go, a launch past the floor refused. (The Linux cgroup block of the C++ test, real memory pressure through PSI, is not ported.)
#[test]
fn memory_classes_keep_the_committed_and_let_the_opportunistic_go() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("limits-classes")?;
    place("", 0);
    // Performances of the memory effect: A two at .5 (18 MiB), B one at .5 (9), C four at .9 (61.6).
    let save = |name: &str, count: u32, gain: f64| -> Res<String> {
        let mut s = session(FRAMES)?;
        for i in 0..count {
            let n = s.add(&format!("{name}{i}"), &fixture, MEMORY)?;
            s.set_parameter(n, GAIN, gain)?;
        }
        s.commit()?;
        blocks(&mut s, FRAMES, 4)?;
        let folder = home.path(&format!("classes-{name}"));
        s.save_performance(&folder)?;
        Ok(folder)
    };
    let (a, b, c) = (save("a", 2, 0.5)?, save("b", 1, 0.5)?, save("c", 4, 0.9)?);
    let own = home.0.join("classes-home");
    data_home(&own)?;
    // Both modes measured at what they declare, so a Performance not open is estimated, not taken at the 32 MiB default.
    let (half, most) = (MIB + (0.5 * (16 * MIB) as f64) as u64, MIB + (0.9 * (16 * MIB) as f64) as u64);
    declarations(&fixture, &own.join("measurements.json"), &[(half, half), (most, most)])?;
    let mut s = session(FRAMES)?;
    // A 110 MiB device: 20 for the system, a floor of 40, a margin of 5; the Performance app (6) and the Library (4) always available.
    s.set_budget(Budget { cpu: 0.9, memory: 0, device: 110 * MIB, system: 20 * MIB, floor: 40 * MIB, margin: 5 * MIB, ..Budget::default() })?;
    let app = |name: &str, reserve: u64| AppMemory { app: name.into(), reserve: reserve * MIB, ..AppMemory::default() };
    s.set_always_available(vec![app("oscairn.performance", 6), app("oscairn.library", 4)])?;
    let m = s.memory_state();
    assert!(
        m.reserved == 30 * MIB && m.share == 75 * MIB,
        "reserved: the system and the always-available apps, running or not; the committed share what is left less the margin"
    );
    s.load_performance(&a, false)?;
    assert_eq!(s.memory_state().committed, 18 * MIB, "the open Performance committed, at its plugins' declarations");
    // A's and B's nodes save the same state: moved and put back after each open (an edit all the same), each counts on its own.
    let touch = |s: &mut Rig| -> Res {
        let n = s.graph().nodes().map(|(id, _)| id).filter(|id| !s.leaving().contains(id)).min().ok_or("no node")?;
        s.set_parameter(n, GAIN, 0.49)?;
        s.set_parameter(n, GAIN, 0.5).map(|_| ())
    };
    touch(&mut s)?;
    // Fill: C fits alone (61.6 of 75) but not beside A (79.6), so it is prepared to cut, as opportunistic data.
    assert!(!s.prepare_performance(&c)?, "C will cut");
    let m = s.memory_state();
    assert!(
        m.next_prepared && !m.next_committed && m.opportunistic > 61 * MIB && m.opportunistic < 62 * MIB,
        "and is prepared anyway, opportunistic: {}",
        m.opportunistic
    );
    // Every app, as the shell would ask before starting each.
    let launch = |s: &mut Rig, name: &str, reserve: u64| s.launch_app(app(name, reserve), false);
    assert!(launch(&mut s, "oscairn.performance", 0)?.admitted, "an always-available app always opens");
    let m = s.memory_state();
    assert!(!m.next_prepared && m.committed == 18 * MIB, "its share, filled with opportunistic data, is let go, the committed untouched");
    let opened = [("oscairn.library", 0), ("oscairn.setlist", 6), ("oscairn.groovebox", 10), ("sound-editor", 9), ("sequencer", 8)];
    for (name, reserve) in opened {
        assert!(launch(&mut s, name, reserve)?.admitted, "an app that fits beside the floor opens: {name}");
    }
    let big = launch(&mut s, "third-party", 12)?;
    assert!(
        !big.admitted && !big.offer_next && big.reason == "needs 12 MiB, 2 free for apps; close oscairn.groovebox (10)",
        "a launch past the floor is refused, saying what closing would free: {}",
        big.reason
    );
    let m = s.memory_state();
    assert!(m.share == 42 * MIB && m.running.len() == 6, "the committed share shrank to what the apps leave: {}", m.share >> 20);
    // A committed next entry fits beside A within that share, and is kept through a refused launch.
    assert!(s.prepare_performance(&b)?, "B is prepared ahead, committed");
    assert!(!launch(&mut s, "third-party", 12)?.admitted && s.memory_state().next_committed, "a refused launch lets nothing committed go");
    // The three apps the player locked stay, so C is refused, naming them; unlocked, they would be let go for it.
    for name in ["oscairn.groovebox", "sound-editor", "sequencer"] {
        s.lock_app(name, true)?;
    }
    let why = s.load_performance(&c, false).err().unwrap_or_default();
    assert!(
        why.contains("oscairn.groovebox (locked, 10 MiB), sound-editor (locked, 9 MiB), sequencer (locked, 8 MiB)"),
        "a Performance past the share names the apps that keep the memory: {why}"
    );
    s.load_performance(&b, false)?;
    touch(&mut s)?;
    assert!(
        s.leaving().len() == 2 && s.memory_state().committed == 27 * MIB,
        "the committed Performance loads, A rings out, both committed: {}",
        s.memory_state().committed >> 20
    );
    // Offered: a launch refused only because of the committed next entry.
    for name in ["oscairn.groovebox", "sound-editor", "sequencer"] {
        s.app_closed(name);
    }
    assert!(s.prepare_performance(&a)?, "A prepared ahead beside B and A's tail");
    let offered = launch(&mut s, "synth-editor", 27)?;
    assert!(!offered.admitted && offered.offer_next, "a launch refused only for the committed next entry offers to let it go: {}", offered.reason);
    assert!(
        launch(&mut s, "synth-editor", 27)?.offer_next && s.launch_app(app("synth-editor", 27), true)?.admitted && !s.memory_state().next_prepared,
        "letting it go opens the app"
    );
    // Memory short (PSI on Linux): one more item let go, the opportunistic first, then a committed next entry.
    assert!(!s.memory_pressure(), "with nothing prepared, nothing to let go");
    s.app_closed("synth-editor");
    assert!(s.prepare_performance(&a)? && s.memory_pressure() && !s.memory_state().next_prepared, "under pressure even a committed next entry goes, last");
    Ok(())
}
