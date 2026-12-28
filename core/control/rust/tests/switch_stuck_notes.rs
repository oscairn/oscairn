// SPDX-License-Identifier: AGPL-3.0-or-later
//! Issue 959: fast Performance switches with notes held. A pad held through a switch (or two, with no block between them)
//! still ends its note when it is let go, as a key does: the outgoing Performance rings out and goes, with no further
//! switch to cut it.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput};

/// One Basic Synth part on the whole keyboard with its own sound: a held note sustains, as an organ's does.
fn performance(home: &Home, name: &str, plugin: &str, variant: u32) -> Res<String> {
    let file = home.path(name);
    let mut s = session(FRAMES)?;
    let n = s.add("synth", plugin, "")?;
    let part = s.add_part("Part", PartInput::default(), None)?;
    s.insert_into_part(part, 0, n, ChainPlace::default())?;
    s.commit()?;
    let id = s.prepare_sound(n, &format!("Sound {variant}"), &[(1, 0.3 + 0.2 * f64::from(variant)), (4, f64::from(variant % 3))], "", "", "", "", "").map_err(|e| e.message)?;
    s.select_sound(n, id, -1).map_err(|e| e.message)?;
    blocks(&mut s, FRAMES, 2)?;
    s.save_performance(&file)?;
    Ok(file)
}

/// Renders until nothing of the earlier Performances is left ringing out and a second has been silent, for at most
/// `seconds`: whether it got there.
fn rings_out(s: &mut Rig, seconds: usize) -> Res<bool> {
    let mut quiet = 0;
    for _ in 0..48000 * seconds / FRAMES {
        let (l, r) = block(s, FRAMES)?;
        quiet = if l.iter().chain(&r).all(|v| v.abs() < 1e-5) { quiet + 1 } else { 0 };
        if s.leaving().is_empty() && quiet > 48000 / FRAMES {
            return Ok(true);
        }
    }
    Ok(false)
}

fn copy_tree_or_file(src: &std::path::Path, dst: &std::path::Path) -> Res {
    if src.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            copy_tree_or_file(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(src, dst).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[test]
fn a_pad_held_through_fast_switches_ends_its_note_when_let_go() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("switch-stuck-pads")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    let other = home.0.join("other-synth.clap");
    copy_tree_or_file(std::path::Path::new(&synth), &other)?;
    let other = other.to_string_lossy().into_owned();
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let a = performance(&home, &format!("a-{name}"), &synth, 0)?;
        let b = performance(&home, &format!("b-{name}"), &other, 1)?;
        let c = performance(&home, &format!("c-{name}"), &synth, 2)?;
        for (route, files) in [("A -> B", vec![&b]), ("A -> B -> C", vec![&b, &c])] {
            for (pedal, gapless) in [(false, false), (true, false), (false, true), (true, true)] {
                let what = format!("{name}, {route}, pedal {pedal}, no block between {gapless}");
                let mut s = session(FRAMES)?;
                s.load_performance(&a, false)?;
                blocks(&mut s, FRAMES, 10)?;
                if pedal {
                    s.controller(64, 127, 0)?;
                }
                s.pad(0, true, 0.8, 0)?;
                s.note(true, 72, 0.8, 0)?; // a key beside it, let go the same way
                blocks(&mut s, FRAMES, 4)?;
                for (i, f) in files.iter().enumerate() {
                    s.load_performance(f, false)?;
                    if !gapless || i + 1 == files.len() {
                        let (l, _) = block(&mut s, FRAMES)?;
                        assert!(i > 0 || peak(&l) > 1e-3, "{what}: the held notes sound on through the change");
                        blocks(&mut s, FRAMES, 2)?; // fast: a few milliseconds apart
                    }
                }
                s.pad(0, false, 0.0, 0)?;
                s.note(false, 72, 0.0, 0)?;
                if pedal {
                    blocks(&mut s, FRAMES, 4)?;
                    s.controller(64, 0, 0)?;
                }
                assert!(rings_out(&mut s, 20)?, "{what}: the pad's note ends when it is let go, with no further switch (still leaving: {:?})", s.leaving());
            }
        }
    }
    Ok(())
}

/// The same plugin in every Performance, so each switch prepares its sounds beside the playing ones (take_notes, ring_out and,
/// from the second switch, choke_retiring): keys held through the switches, or let go and others pressed between them, end
/// when let go.
#[test]
fn keys_held_through_fast_same_plugin_switches_end_when_let_go() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("switch-stuck-beside")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let a = performance(&home, &format!("a-{name}"), &synth, 0)?;
        let b = performance(&home, &format!("b-{name}"), &synth, 1)?;
        let c = performance(&home, &format!("c-{name}"), &synth, 2)?;
        for (route, files) in [("A -> B", vec![&b]), ("A -> B -> C", vec![&b, &c]), ("A -> B -> A", vec![&b, &a]), ("A -> B -> C -> A", vec![&b, &c, &a])] {
            for (pedal, gapless, between) in [(false, false, false), (true, false, false), (false, true, false), (false, false, true), (true, false, true)] {
                let what = format!("{name}, {route}, pedal {pedal}, no block between {gapless}, keys moved between {between}");
                let mut s = session(FRAMES)?;
                s.load_performance(&a, false)?;
                blocks(&mut s, FRAMES, 10)?;
                if pedal {
                    s.controller(64, 127, 0)?;
                }
                s.note(true, 60, 0.8, 0)?;
                s.note(true, 64, 0.8, 0)?;
                blocks(&mut s, FRAMES, 4)?;
                for (i, f) in files.iter().enumerate() {
                    s.load_performance(f, false)?;
                    if !gapless || i + 1 == files.len() {
                        blocks(&mut s, FRAMES, 2)?;
                    }
                    if between {
                        // a key let go and another pressed between the switches, as a player does
                        s.note(false, 60 + 4 * i as i32, 0.0, 0)?;
                        s.note(true, 67 + i as i32, 0.8, 0)?;
                        blocks(&mut s, FRAMES, 2)?;
                    }
                }
                for k in 55..80 {
                    s.note(false, k, 0.0, 0)?;
                }
                if pedal {
                    blocks(&mut s, FRAMES, 4)?;
                    s.controller(64, 0, 0)?;
                }
                assert!(rings_out(&mut s, 20)?, "{what}: the keys' notes end when they are let go (still leaving: {:?})", s.leaving());
            }
        }
    }
    Ok(())
}
