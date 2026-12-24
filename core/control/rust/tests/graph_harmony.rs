// SPDX-License-Identifier: AGPL-3.0-or-later
//! A part's key and the chord held at its input reach the plugins of its chain, as core/engine/tests/harmony.cpp drove it, with the
//! follower fixture (which writes the chord, the scale and the beat it is handed to its audio channels 0, 1 and 2, and saves the
//! harmony it reads). In the engine and in a worker, at 256- and 37-sample blocks. The recognition of chords is a unit test beside
//! the code (engine run.rs).
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use clap_sys::events::CLAP_TRANSPORT_HAS_TEMPO;
use common::{fixtures, place, placements, still_transport, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Harmony, Zone};
use oscairn_engine_core::Event;

const DORIAN: u16 = 1 | 1 << 2 | 1 << 3 | 1 << 5 | 1 << 7 | 1 << 9 | 1 << 10;
const MAJOR_SCALE: u16 = 1 | 1 << 2 | 1 << 4 | 1 << 5 | 1 << 7 | 1 << 9 | 1 << 11;
const CHORD_MAJOR: i32 = 1;
const CHORD_MINOR: i32 = 2;
const CHORD_POWER: i32 = 7;
fn code(kind: i32, root: i32, bass: i32) -> f32 {
    (kind + 100 * root + 10000 * bass) as f32
}
fn zone(transpose: i8, channels: u16) -> Zone {
    Zone::new([0, 127], [0.0, 1.0], channels, transpose, 1.0, 0.0)
}
fn part(key: u32, nodes: Vec<u32>, input: bool, zones: Vec<Zone>, root: u8, scale: u16) -> Harmony {
    Harmony { key, nodes, input, zones, root, scale }
}
/// The harmony the fixture saved, as the host extension gave it: its key root, scale and chord and the keys held; None when it
/// read none.
type Saved = (u8, u16, [u8; 3], [u64; 2]);

fn read_state(g: &GraphRig, node: u32, home: &Home) -> Res<Option<Saved>> {
    let dir = home.0.to_string_lossy().into_owned();
    let _ = std::fs::remove_dir_all(&dir);
    g.host(node).save_state(&dir).map_err(|f| f.message)?;
    let bytes = std::fs::read(std::path::Path::new(&dir).join("state.clap")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    // oscairn_harmony_t: key root, chord root, chord type, chord bass, scale (u16), reserved (u16), the held keys (two words).
    if bytes.len() != 24 {
        return Ok(None);
    }
    let word = |at: usize| u64::from_ne_bytes(bytes[at..at + 8].try_into().unwrap_or_default());
    Ok(Some((bytes[0], u16::from_ne_bytes([bytes[4], bytes[5]]), [bytes[1], bytes[2], bytes[3]], [word(8), word(16)])))
}

#[test]
fn key_scale_and_chord_changes_reach_a_plugin_at_their_samples() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FOLLOWER"]) else { return Ok(()) };
    let home = Home::new("harmony")?;
    for (name, worker, hosts) in placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        for block in [256usize, 37] {
            let at = format!("{name}, {block}-sample blocks: ");
            let mut g = GraphRig::new(48000.0, block as u32)?;
            g.graph.set_offline(true)?;
            let f = g.graph.add(&fixture, "")?;
            g.graph.set_harmonies(&[part(1, vec![f], true, vec![zone(2, 0xffff)], 2, DORIAN)]).map_err(|r| r.0.to_owned())?;
            g.graph.commit(false).map_err(|r| r.0.to_owned())?;
            // Keys pressed: C E G at 100 (D major after the zone), E released at 300 (D5), E flat at 500 (D minor). The transport stays stopped.
            let presses = [(100usize, true, 60i16), (100, true, 64), (100, true, 67), (300, false, 64), (500, true, 63)];
            let mut stopped = still_transport();
            (stopped.flags, stopped.tempo) = (CLAP_TRANSPORT_HAS_TEMPO, 120.0);
            g.sends = Some(Some(stopped));
            let (mut chords, mut scales) = (Vec::new(), Vec::new());
            for pos in (0..1024).step_by(block) {
                let events: Vec<Event> = presses.iter().filter(|p| (pos..pos + block).contains(&p.0)).map(|p| Event::note(p.1, p.2, 0.8, (p.0 - pos) as u32, 0, 0)).collect();
                assert!(g.block(block, &events).0, "{at}process");
                for (c, into) in [(0, &mut chords), (1, &mut scales)] {
                    match g.audio.audio_output(f, c, block as u32) {
                        Some(seen) => into.extend_from_slice(seen),
                        None => into.extend(std::iter::repeat_n(-2.0f32, block)),
                    }
                }
            }
            assert_eq!(scales[0], f32::from(DORIAN) + 10000.0 * 2.0, "{at}the part's key, D Dorian, from the first sample");
            assert!(chords[0] == 0.0 && chords[99] == 0.0, "{at}no chord before a key is held");
            assert_eq!(chords[100], code(CHORD_MAJOR, 2, 2), "{at}D major at sample 100 (C E G through the zone)");
            assert!(chords[299] == code(CHORD_MAJOR, 2, 2) && chords[300] == code(CHORD_POWER, 2, 2), "{at}D5 at sample 300: {}", chords[300]);
            assert!(chords[499] == code(CHORD_POWER, 2, 2) && chords[500] == code(CHORD_MINOR, 2, 2), "{at}D minor at sample 500: {}", chords[500]);
            // On the main thread, the harmony as of the last block (the fixture saves what it reads).
            let held = [62usize, 65, 69].iter().fold([0u64; 2], |mut h, k| {
                h[k / 64] |= 1 << (k % 64);
                h
            });
            assert_eq!(read_state(&g, f, &home)?, Some((2, DORIAN, [2, CHORD_MINOR as u8, 2], held)), "{at}the main thread reads D Dorian, D minor, its keys");
        }
    }
    place("", 0);
    Ok(())
}

// The host extension follows the plugin's part: moved to another part it reads that part's harmony, taken out of every part (or its
// part's harmony gone) it reads none, as before its first block, and put back it reads its part's again.
#[test]
fn the_harmony_follows_the_plugins_part() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FOLLOWER"]) else { return Ok(()) };
    let home = Home::new("harmony-leaving")?;
    for (name, worker, hosts) in placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        let mut g = GraphRig::new(48000.0, 256)?;
        g.sends = Some(None);
        g.graph.set_offline(true)?;
        let f = g.graph.add(&fixture, "")?;
        let read = |g: &mut GraphRig| -> Res<Option<(u8, u16)>> {
            assert!(g.block(256, &[]).0, "{name}: process");
            Ok(read_state(g, f, &home)?.map(|s| (s.0, s.1)))
        };
        let set = |g: &mut GraphRig, parts: &[Harmony]| -> Res {
            g.graph.set_harmonies(parts).map_err(|r| r.0.to_owned())?;
            g.graph.commit(false).map_err(|r| r.0.to_owned())
        };
        set(&mut g, &[part(1, vec![f], false, vec![], 2, DORIAN), part(2, vec![], false, vec![], 7, MAJOR_SCALE)])?;
        assert_eq!(read(&mut g)?, Some((2, DORIAN)), "{name}: in part 1, D Dorian");
        set(&mut g, &[part(1, vec![], false, vec![], 2, DORIAN), part(2, vec![f], false, vec![], 7, MAJOR_SCALE)])?;
        assert_eq!(read(&mut g)?, Some((7, MAJOR_SCALE)), "{name}: moved to part 2, G major");
        set(&mut g, &[part(1, vec![], false, vec![], 2, DORIAN), part(2, vec![], false, vec![], 7, MAJOR_SCALE)])?;
        assert_eq!(read(&mut g)?, None, "{name}: taken out of its part, no harmony, not part 2's last");
        set(&mut g, &[part(1, vec![f], false, vec![], 2, DORIAN)])?;
        assert_eq!(read(&mut g)?, Some((2, DORIAN)), "{name}: back in part 1, D Dorian again");
        set(&mut g, &[])?;
        assert_eq!(read(&mut g)?, None, "{name}: its part's harmony gone, no harmony");
    }
    place("", 0);
    Ok(())
}

// Turning a part's input off (or moving its zones off the channel) while keys are down must not leave the harmony holding them: the
// releases never reach it, and every block would re-send a chord nobody holds.
#[test]
fn turning_the_input_off_does_not_leave_the_harmony_holding_keys() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FOLLOWER"]) else { return Ok(()) };
    let _home = Home::new("graph-harmony-stale")?;
    place("", 0);
    for by_zones in [false, true] {
        let at = if by_zones { "a zone change dropping the channel: " } else { "the input turned off: " };
        let mut g = GraphRig::new(48000.0, 256)?;
        g.graph.set_offline(true)?;
        let f = g.graph.add(&fixture, "")?;
        g.graph.set_harmonies(&[part(1, vec![f], true, vec![], 0, DORIAN)]).map_err(|r| r.0.to_owned())?;
        g.graph.commit(false).map_err(|r| r.0.to_owned())?;
        let keys = [Event::note(true, 53, 1.0, 0, 0, 0), Event::note(true, 57, 1.0, 0, 0, 0), Event::note(true, 60, 1.0, 0, 0, 0)];
        assert!(g.block(256, &keys).0, "{at}process F A C");
        let chord = |g: &GraphRig| g.audio.audio_output(f, 0, 256).map_or(-2.0, |c| c[255]);
        assert_eq!(chord(&g), code(CHORD_MAJOR, 5, 5), "{at}F major from the held keys");
        let other_channel = zone(0, 0xFFFE);
        g.graph.set_harmonies(&[if by_zones { part(1, vec![f], true, vec![other_channel], 0, DORIAN) } else { part(1, vec![f], false, vec![], 0, DORIAN) }]).map_err(|r| r.0.to_owned())?;
        g.graph.commit(false).map_err(|r| r.0.to_owned())?;
        assert!(g.block(256, &[]).0 && chord(&g) == 0.0, "{at}the chord is gone, not re-sent every block: {}", chord(&g));
    }
    Ok(())
}
