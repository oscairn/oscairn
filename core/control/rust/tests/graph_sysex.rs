// SPDX-License-Identifier: AGPL-3.0-or-later
//! SysEx between plugins, as core/engine/tests/sysex.cpp drove it: the fixture's source sends notes and SysEx on a note wire to its
//! echo, which sends on what it receives; the graph's listener sees what the echo sent. At 256- and 37-sample blocks, in the
//! engine and in workers.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, placements, still_transport, GraphRig, Home, Res};
use oscairn_engine_core::graph::Listener;
use oscairn_engine_core::Event;

const BIG: u32 = 60 * 1024;
const NOTE_ON: u16 = 0;
const MIDI_SYSEX: u16 = 11;

/// tests/sysex_fixture.h's fill: F0 7D, then 7-bit bytes that depend on the seed, then F7.
fn fill(size: u32, seed: u32) -> Vec<u8> {
    let mut bytes = vec![0u8; size as usize];
    bytes[0] = 0xF0;
    bytes[1] = 0x7D;
    for i in 2..size.saturating_sub(1) {
        bytes[i as usize] = ((i * 31 + seed * 7 + (i >> 8)) & 0x7F) as u8;
    }
    bytes[size as usize - 1] = 0xF7;
    bytes
}

/// What the echo sent: each event's absolute sample, type, key, and for SysEx its bytes.
#[derive(Default)]
struct Recorder {
    node: u32,
    block_start: i64,
    seen: Vec<(i64, u16, i16, Vec<u8>)>,
}
impl Listener for Recorder {
    #[allow(unsafe_code)] // a SysEx event names its bytes by pointer
    fn events(&mut self, node: u32, events: &[Event], emitted: bool) {
        if node != self.node || !emitted {
            return;
        }
        for e in events.iter().filter(|e| e.space() == 0) {
            let at = self.block_start + i64::from(e.time());
            match e.kind() {
                NOTE_ON => self.seen.push((at, NOTE_ON, e.i16_at(24), Vec::new())),
                MIDI_SYSEX => {
                    let (buffer, size) = (e.i64_at(24) as usize as *const u8, e.u32_at(32) as usize);
                    // SAFETY: a clap_event_midi_sysex's buffer is `size` bytes, valid while the block's events are (here, the call).
                    self.seen.push((at, MIDI_SYSEX, -1, unsafe { std::slice::from_raw_parts(buffer, size) }.to_vec()));
                }
                kind => self.seen.push((at, kind, -1, Vec::new())),
            }
        }
    }
}

#[test]
fn sysex_arrives_in_order_byte_for_byte_at_its_sample_and_over_limit_messages_are_dropped_and_counted() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_SYSEX"]) else { return Ok(()) };
    let _home = Home::new("graph-sysex")?;
    for (name, worker, hosts) in placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        for block in [256usize, 37] {
            let at = format!("{name}, {block}-sample blocks: ");
            let mut g = GraphRig::new(48000.0, block as u32)?;
            g.graph.set_offline(true)?;
            g.sends = Some(Some(still_transport()));
            let (source, echo) = (g.graph.add(&fixture, "org.oscairn.test.sysex-source")?, g.graph.add(&fixture, "org.oscairn.test.sysex-echo")?);
            assert!([source, echo].iter().all(|n| g.host(*n).takes_sysex() && g.host(*n).emits_sysex()), "{at}plugins with MIDI note ports take and send SysEx");
            g.graph.connect_notes(source, echo, &[]).map_err(|r| r.0.to_owned())?;
            g.graph.commit(false).map_err(|r| r.0.to_owned())?;
            let mut recorder = Recorder { node: echo, ..Recorder::default() };
            for pos in (0..2048).step_by(block) {
                recorder.block_start = pos as i64;
                assert!(g.block_listening(block, &[], &mut recorder).0, "{at}process");
            }
            let note = |time: i64, key: i16, next: &mut usize| {
                let ok = recorder.seen.get(*next).is_some_and(|s| s.1 == NOTE_ON && s.2 == key && s.0 == time);
                assert!(ok, "{at}note {key} at {time} in its place");
                *next += 1;
            };
            let sysex = |time: i64, seed: u32, size: u32, next: &mut usize| {
                let ok = recorder.seen.get(*next).is_some_and(|s| s.1 == MIDI_SYSEX && s.0 == time && s.3 == fill(size, seed));
                assert!(ok, "{at}message {seed} ({size} bytes) at {time}, byte for byte, in its place: {:?}", recorder.seen.get(*next).map(|s| (s.0, s.1, s.3.len())));
                *next += 1;
            };
            let mut n = 0;
            note(37, 60, &mut n);
            sysex(37, 1, BIG, &mut n);
            note(37, 61, &mut n);
            sysex(37, 2, 16, &mut n);
            for seed in 10..14 {
                sysex(1000, seed, BIG, &mut n);
            }
            assert_eq!(recorder.seen.len(), n, "{at}{} events arrived, {n} expected: the over-limit ones dropped", recorder.seen.len());
            // The source's host refused the message over 64 KiB and the fifth at sample 1000.
            assert_eq!(g.host(source).statistics().dropped_events, 2, "{at}two drops counted");
            assert_eq!(g.host(echo).statistics().dropped_events, 0, "{at}nothing dropped at the echo");
        }
    }
    place("", 0);
    Ok(())
}

#[test]
fn a_pool_exists_only_where_sysex_can_go() -> Res {
    let Some([delay, kick]) = fixtures(["OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-sysex-pools")?;
    for (name, worker, hosts) in placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        let mut g = GraphRig::new(48000.0, 256)?;
        g.graph.set_offline(true)?;
        let (d, synth) = (g.graph.add(&delay, "org.oscairn.delay")?, g.graph.add(&kick, "org.kick.test.synth")?);
        assert!(!g.host(d).takes_sysex() && !g.host(d).emits_sysex(), "{name}: a plugin without a note port neither takes nor sends SysEx");
        assert!(g.host(synth).takes_sysex() && !g.host(synth).emits_sysex(), "{name}: one with a MIDI note input and no note output takes it and sends none");
    }
    place("", 0);
    Ok(())
}
