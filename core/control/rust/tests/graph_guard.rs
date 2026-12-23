// SPDX-License-Identifier: AGPL-3.0-or-later
//! guard.cpp on the Rust engine's Graph alone: RFC 0045's no-glitch guard. Notes give way before blocks are lost, whatever
//! would lose them: a worker's effect losing blocks (losses, limit-first, starved, pedalled), the chain after an instrument
//! (chain, asleep), a chord from silence (burst), and the callback reaching its deadline (deadline). Plugins are the voice
//! fixture's, in workers of their own except where a case says the engine's process. Played paced on a real-time thread, so
//! the cases are `ignore`d here and run alone by control-rust-timing; where the machine is a loaded CI runner (CI set) only
//! the claim that notes give way is checked, not how soon the losses stop.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::graph::Graph;
use oscairn_engine_core::Event;

const FRAMES: usize = 128;
const COSTLY: &str = "org.oscairn.test.costly-effect";
/// The callback's whole deadline: the period less the engine's mixing reserve, in microseconds.
const DEADLINE_US: f64 = FRAMES as f64 / 48000.0 * 1e6 * 0.85;

fn gave_up(g: &Graph, n: u32) -> u64 {
    let c = g.note_cost(n).unwrap_or_default();
    c.stolen + c.stolen_for_device + c.hard_chokes + c.stolen_for_loss + c.stolen_for_deadline
}
fn misses(g: &Graph, n: u32) -> u64 {
    g.node(n).map_or(0, |h| h.host.statistics().deadline_misses)
}
fn restarts(g: &Graph, n: u32) -> u64 {
    g.node(n).map_or(0, |h| h.host.statistics().restarts)
}
/// `count` notes of one MIDI channel struck two blocks apart from block 20, held.
fn held(block: u32, count: u32, channel: i16) -> Vec<Event> {
    if block >= 20 && block < 20 + 2 * count && block.is_multiple_of(2) {
        vec![Event::note(true, 48 + ((block - 20) / 2 * 3) as i16, 1.0, 0, channel, 0)]
    } else {
        Vec::new()
    }
}
fn env(set: &[(&str, &str)]) {
    for (k, v) in set {
        fixture_env(k, Some(v));
    }
}
fn unset(names: &[&str]) {
    for k in names {
        fixture_env(k, None);
    }
}
/// A rig with the voice fixture in workers (or `worker` empty: the engine's process).
fn rig(worker: &str, name: &str) -> Res<(Home, GraphRig)> {
    let home = Home::new(name)?;
    place(worker, 0);
    Ok((home, GraphRig::new(48000.0, FRAMES as u32)?))
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn lost_blocks_make_the_instrument_give_notes_up() -> Res {
    let Some([voices, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let (_home, mut g) = rig(&worker, "guard-losses")?;
    env(&[("OSCAIRN_FIXTURE_VOICE_US", "100")]);
    let instrument = g.graph.add(&voices, "")?;
    env(&[("OSCAIRN_FIXTURE_EFFECT_US", "1700"), ("OSCAIRN_FIXTURE_EFFECT_LEVEL", "0.12")]);
    let fx = g.graph.add(&voices, COSTLY)?; // its settings stay for a worker restarted
    g.feed(instrument, None)?;
    g.wire(instrument, fx)?;
    g.wire(fx, 0xFFFF_FFFF)?;
    g.commit()?;
    g.graph.set_voice_budget(-1.0);
    let (mut at200, mut at500) = (0, 0);
    g.play(FRAMES, 800, Left::None, None, |graph, block| {
        if block == 200 {
            at200 = misses(graph, fx);
        }
        if block == 500 {
            at500 = misses(graph, fx);
        }
        held(block, 8, 0)
    });
    unset(&["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_FIXTURE_EFFECT_US", "OSCAIRN_FIXTURE_EFFECT_LEVEL"]);
    let late = misses(&g.graph, fx) - at500;
    eprintln!("losses: gave up {}; the effect lost {at200} blocks by block 200, {late} from 500 to 800, restarted {}", gave_up(&g.graph, instrument), restarts(&g.graph, fx));
    assert!(gave_up(&g.graph, instrument) > 0, "blocks lost after an instrument give its notes up");
    if !relaxed() {
        assert!(late <= 5, "once its notes have given way, the effect after it loses (almost) no block: {late}");
    }
    Ok(())
}

/// The instrument, an insert of 700 us and a bus of 600 us, each in a worker waiting to the callback's deadline.
fn chain(g: &mut GraphRig, voices: &str) -> Res<u32> {
    env(&[("OSCAIRN_WORKER_DEADLINE", "1"), ("OSCAIRN_FIXTURE_VOICE_US", "90")]);
    let instrument = g.graph.add(voices, "")?;
    env(&[("OSCAIRN_FIXTURE_EFFECT_US", "700")]);
    let insert = g.graph.add(voices, COSTLY)?;
    env(&[("OSCAIRN_FIXTURE_EFFECT_US", "600")]);
    let bus = g.graph.add(voices, COSTLY)?;
    unset(&["OSCAIRN_FIXTURE_EFFECT_US", "OSCAIRN_WORKER_DEADLINE", "OSCAIRN_FIXTURE_VOICE_US"]); // a worker restarted would lose its cost; the case needs none
    g.feed(instrument, None)?;
    g.wire(instrument, insert)?;
    g.wire(insert, bus)?;
    g.wire(bus, 0xFFFF_FFFF)?;
    g.commit()?;
    g.graph.set_voice_budget(-1.0);
    Ok(instrument)
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn the_lane_leaves_room_for_the_chain_after_it() -> Res {
    let Some([voices, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let (_home, mut g) = rig(&worker, "guard-chain")?;
    let instrument = chain(&mut g, &voices)?;
    g.play(FRAMES, 600, Left::Whole, None, |_, block| held(block, 10, 0));
    let limit = f64::from(g.graph.note_cost(instrument).unwrap_or_default().lane_limit);
    eprintln!("chain: the instrument gave up {} notes, its lane's limit {limit:.0} us", gave_up(&g.graph, instrument));
    assert!(gave_up(&g.graph, instrument) > 0, "an instrument's notes give way for the chain after it");
    assert!(limit > 0.0 && limit < 0.8 * (DEADLINE_US - 1300.0) + 50.0, "its lane's limit leaves room for the chain after it: {limit}");
    Ok(())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn an_effect_asleep_counts_at_its_cost_awake() -> Res {
    let Some([voices, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let (_home, mut g) = rig(&worker, "guard-asleep")?;
    let instrument = chain(&mut g, &voices)?;
    // The notes end at block 200 and the effects fall asleep; the first notes into them were costed before they slept.
    g.play(FRAMES, 1200, Left::Whole, None, |_, block| {
        if block == 200 {
            (0..3).map(|i| Event::note(false, 48 + i * 3, 0.0, 0, 0, 0)).collect()
        } else {
            held(block, 3, 0)
        }
    });
    let limit = f64::from(g.graph.note_cost(instrument).unwrap_or_default().lane_limit);
    eprintln!("asleep: the instrument lane's limit with the chain after it asleep {limit:.0} us");
    assert!(limit > 0.0 && limit < 0.8 * (DEADLINE_US - 1300.0) + 50.0, "an effect asleep counts at its cost awake: {limit}");
    Ok(())
}

/// Eight notes from silence into one in-process instrument, its cost per voice seeded at `seed` us and really `real`, all in one
/// block or a block apart: the plugin's own voices sounding 40 blocks later (or the host's), and the notes the host gave up.
fn burst(voices: &str, own: bool, seed: f64, real: f64, spaced: bool) -> Res<(u32, u64)> {
    let (_home, mut g) = rig("", "guard-burst")?;
    env(&[("OSCAIRN_FIXTURE_VOICE_US", &real.to_string()), ("OSCAIRN_FIXTURE_REPORT_US", &seed.to_string())]);
    if own {
        env(&[("OSCAIRN_FIXTURE_VOICE_BUDGET", "1")]);
    }
    let a = g.graph.add(voices, "")?;
    unset(&["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_FIXTURE_VOICE_BUDGET", "OSCAIRN_FIXTURE_REPORT_US"]);
    g.feed(a, None)?;
    g.wire(a, 0xFFFF_FFFF)?;
    g.commit()?;
    g.graph.set_voice_budget(-1.0);
    g.graph.seed_note_cost(a, 20.0, seed);
    for block in 0..if spaced { 200 } else { 60 } {
        let events: Vec<Event> = (0..8u32).filter(|i| block == 10 + if spaced { i * 20 } else { 0 }).map(|i| Event::note(true, 48 + i as i16 * 2, 1.0, 0, 0, 0)).collect();
        g.block(FRAMES, &events);
    }
    let voices = if own { g.graph.node(a).map_or(0, |h| h.host.voice_report().0) } else { g.graph.sounding(a) };
    Ok((voices, gave_up(&g.graph, a)))
}

#[test]
fn a_chord_from_silence_sounds_whole() -> Res {
    let Some([voices]) = fixtures(["OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let (whole, spaced, slow, plain) = (burst(&voices, true, 150.0, 10.0, false)?, burst(&voices, true, 150.0, 10.0, true)?, burst(&voices, true, 150.0, 300.0, false)?, burst(&voices, false, 150.0, 10.0, false)?);
    eprintln!("burst: eight notes in a block {} voices, spaced {}, really too slow {}; without the extension {} notes sound, {} given up", whole.0, spaced.0, slow.0, plain.0, plain.1);
    assert_eq!(whole.0, 8, "a chord from silence sounds whole where the lane's time allows it");
    assert_eq!(spaced.0, 8, "spaced notes the same");
    assert!(slow.0 > 0 && slow.0 < 8, "really too slow, its limit falls: {}", slow.0);
    assert!(plain.0 == 8 && plain.1 == 0, "a plugin without the extension: every note sounds");
    Ok(())
}

/// The losses case with the instrument giving up its own voices (`ignore`: ignoring its limit): the notes the host holds, the
/// voices it sounds.
fn limited(voices: &str, worker: &str, ignore: bool) -> Res<(u32, u32)> {
    let (_home, mut g) = rig(worker, "guard-limit")?;
    env(&[("OSCAIRN_FIXTURE_VOICE_US", "100"), ("OSCAIRN_FIXTURE_VOICE_BUDGET", "1")]);
    if ignore {
        env(&[("OSCAIRN_FIXTURE_IGNORE_LIMIT", "1")]);
    }
    let instrument = g.graph.add(voices, "")?;
    env(&[("OSCAIRN_FIXTURE_EFFECT_US", "1700"), ("OSCAIRN_FIXTURE_EFFECT_LEVEL", "0.12")]);
    let fx = g.graph.add(voices, COSTLY)?;
    g.feed(instrument, None)?;
    g.wire(instrument, fx)?;
    g.wire(fx, 0xFFFF_FFFF)?;
    g.commit()?;
    g.graph.set_voice_budget(-1.0);
    g.play(FRAMES, 800, Left::None, None, |_, block| held(block, 8, 0));
    unset(&["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_FIXTURE_EFFECT_US", "OSCAIRN_FIXTURE_EFFECT_LEVEL", "OSCAIRN_FIXTURE_VOICE_BUDGET", "OSCAIRN_FIXTURE_IGNORE_LIMIT"]);
    Ok((g.graph.sounding(instrument), g.graph.node(instrument).map_or(0, |h| h.host.voice_report().0)))
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn lost_blocks_lower_the_plugins_own_limit_first() -> Res {
    let Some([voices, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let (own_held, own_voices) = limited(&voices, &worker, false)?;
    let (ignoring_held, ignoring_voices) = limited(&voices, &worker, true)?;
    eprintln!("limit-first: keeping to its limit, the host holds {own_held} notes, it sounds {own_voices} voices; ignoring it: {ignoring_held}, {ignoring_voices}");
    // The host fades a note of one keeping to its limit only once that limit is down to a voice and losses go on.
    assert!(own_voices < own_held && own_held >= 6, "lost blocks lower the plugin's limit: it gives up its own voices first, the host's notes kept");
    assert!(ignoring_held + 4 <= own_held, "a plugin that ignores its limit has notes faded from outside");
    Ok(())
}

/// Two parts (channels 0 and 1) into a bus effect of 1600 us in a worker of its own, which loses blocks.
fn two_parts(g: &mut GraphRig, voices: &str) -> Res<(u32, u32, u32)> {
    let (a, b) = (g.graph.add(voices, "")?, g.graph.add(voices, "")?);
    env(&[("OSCAIRN_FIXTURE_EFFECT_US", "1600"), ("OSCAIRN_FIXTURE_EFFECT_LEVEL", "0.4")]);
    let bus = g.graph.add(voices, COSTLY)?;
    for p in 0..2 {
        let n = if p == 0 { a } else { b };
        g.feed(n, Some(GraphRig::part_zone(p)))?;
        g.wire(n, bus)?;
    }
    g.wire(bus, 0xFFFF_FFFF)?;
    g.commit()?;
    g.graph.set_voice_budget(-1.0);
    Ok((a, b, bus))
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn starved_parts_give_voices_up_and_keep_them_down() -> Res {
    let Some([voices, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let (_home, mut g) = rig(&worker, "guard-starved")?;
    env(&[("OSCAIRN_FIXTURE_VOICE_US", "40"), ("OSCAIRN_FIXTURE_VOICE_BUDGET", "1")]);
    let (a, b, bus) = two_parts(&mut g, &voices)?;
    let (mut first, mut early, mut within40, mut at500, mut mark) = (0u32, 0u64, 0u64, 0u64, 0u64);
    g.play(FRAMES, 800, Left::None, None, |graph, block| {
        let lost = misses(graph, bus);
        if first == 0 && lost > 0 {
            first = block;
        }
        let given = |g: &Graph| [a, b].iter().map(|&n| g.note_cost(n).map_or(0, |c| c.stolen_for_loss + c.stolen_for_deadline)).sum::<u64>();
        if first > 0 && block == first + 10 {
            early = given(graph);
        }
        if first > 0 && block == first + 40 {
            within40 = given(graph);
        }
        if block == 500 {
            at500 = lost;
        }
        mark = lost;
        let mut e = held(block, 8, 0);
        e.extend(held(block, 8, 1));
        e
    });
    unset(&["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_FIXTURE_VOICE_BUDGET", "OSCAIRN_FIXTURE_EFFECT_US", "OSCAIRN_FIXTURE_EFFECT_LEVEL"]);
    let late = mark - at500;
    eprintln!("starved: first lost block {first}, voices given up within 10 blocks {early}, within 40 {within40}, blocks lost from 500 to 800 {late}");
    assert!(first > 0, "the bus effect loses blocks");
    // A slow runner reacts later: relaxed, within 40 blocks.
    assert!(early > 0 || (relaxed() && within40 > 0), "voices go within a few blocks of the first loss");
    if !relaxed() {
        assert!(late <= 5, "and keep going until losses stop: {late}");
    }
    Ok(())
}

/// A pedalled passage: two parts taking the sustain pedal, own-voices or not, into a bus effect losing blocks; the pedal down from
/// block 10, each part's sixteen keys struck a block apart and let go the next, then one struck again every 8 blocks, never all
/// let go. The effect's first lost block, the voices given up and the effect's losses from block 500 to 800.
fn pedalled(voices: &str, worker: &str, own: bool) -> Res<(u32, u64, u64)> {
    let (_home, mut g) = rig(worker, "guard-pedalled")?;
    env(&[("OSCAIRN_FIXTURE_VOICE_US", "40"), ("OSCAIRN_FIXTURE_SUSTAIN", "1")]);
    if own {
        env(&[("OSCAIRN_FIXTURE_VOICE_BUDGET", "1")]);
    }
    let (a, b, bus) = two_parts(&mut g, voices)?;
    let (mut first, mut at500, mut mark) = (0u32, 0u64, 0u64);
    g.play(FRAMES, 800, Left::None, None, |graph, block| {
        let lost = misses(graph, bus);
        if first == 0 && lost > 0 {
            first = block;
        }
        if block == 500 {
            at500 = lost;
        }
        mark = lost;
        let mut e = Vec::new();
        for p in 0..2i16 {
            if block == 10 {
                e.push(Event::midi(0xb0 | p as u8, 64, 127, 0));
            }
            let key = if (20..52).contains(&block) { Some((block - 20) / 2) } else if block >= 52 && block % 8 == 0 { Some(block / 8 % 16) } else { None };
            if let Some(key) = key.filter(|_| block.is_multiple_of(2)) {
                e.push(Event::note(true, 48 + key as i16, 1.0, 0, p, 0));
            }
            let up = if (21..53).contains(&block) { Some((block - 21) / 2) } else if block >= 53 && block % 8 == 1 { Some(block / 8 % 16) } else { None };
            if let Some(up) = up.filter(|_| block % 2 == 1) {
                e.push(Event::note(false, 48 + up as i16, 0.0, 0, p, 0));
            }
        }
        e
    });
    unset(&["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_FIXTURE_SUSTAIN", "OSCAIRN_FIXTURE_VOICE_BUDGET", "OSCAIRN_FIXTURE_EFFECT_US", "OSCAIRN_FIXTURE_EFFECT_LEVEL"]);
    Ok((first, gave_up(&g.graph, a) + gave_up(&g.graph, b), mark - at500))
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn voices_held_by_the_pedal_give_way() -> Res {
    let Some([voices, worker]) = fixtures(["OSCAIRN_TEST_VOICES", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let (plain, own) = (pedalled(&voices, &worker, false)?, pedalled(&voices, &worker, true)?);
    eprintln!("pedalled: plain parts: first lost block {}, {} voices given up, {} blocks lost from 500 to 800; giving up their own: {}, {}, {}", plain.0, plain.1, plain.2, own.0, own.1, own.2);
    assert!(plain.0 > 0 && own.0 > 0, "the bus effect loses blocks");
    assert!(plain.1 > 0 && own.1 > 0, "voices held by the pedal give way");
    if !relaxed() {
        assert!(plain.2 <= 5 && own.2 <= 5, "and the losses stop, the pedal still down");
    }
    Ok(())
}

/// Two bars of two in four blocks reaching the time left them: the guard counts that as the callback's time run out.
fn reached(took: &[f64], left_us: f64) -> bool {
    (0..took.len()).any(|i| took[i] >= left_us && (i + 1..took.len().min(i + 4)).any(|j| took[j] >= left_us))
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn notes_give_way_when_the_callback_reaches_its_deadline() -> Res {
    let Some([voices]) = fixtures(["OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let _home = Home::new("guard-deadline")?;
    place("", 0); // in the engine's process: one lane per instrument, each within its time
    env(&[("OSCAIRN_FIXTURE_VOICE_US", "20")]);
    let mut given = [0u64; 4];
    let (mut heavy_reached, mut ample_reached) = (false, false);
    #[allow(clippy::needless_range_loop)] // the run number also picks the settings
    for run in 0..4 {
        if run == 3 {
            env(&[("OSCAIRN_DEADLINE_SLACK_US", "900")]);
        }
        let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
        unset(&["OSCAIRN_DEADLINE_SLACK_US"]);
        let (a, b) = (g.graph.add(&voices, "")?, g.graph.add(&voices, "")?);
        for p in 0..2 {
            let n = if p == 0 { a } else { b };
            g.feed(n, Some(GraphRig::part_zone(p))).and_then(|()| g.wire(n, 0xFFFF_FFFF))?;
        }
        g.commit()?;
        g.graph.set_voice_budget(-1.0);
        let mut took = Vec::new();
        // Run 0 gives the callback no time after its block, run 2 the whole of it, the others 1000 us.
        let left = match run {
            0 => Left::Us(0),
            2 => Left::Whole,
            _ => Left::Us(1000),
        };
        let left_us = match run {
            0 => 0.0,
            2 => DEADLINE_US,
            _ => 1000.0,
        };
        g.play(FRAMES, 400, left, Some(&mut took), |_, block| {
            let mut e = held(block, 6, 0);
            e.extend(held(block, 6, 1));
            e
        });
        if run == 1 {
            heavy_reached = reached(&took, left_us);
        }
        if run == 2 {
            ample_reached = reached(&took, left_us);
        }
        given[run] = gave_up(&g.graph, a) + gave_up(&g.graph, b);
    }
    unset(&["OSCAIRN_FIXTURE_VOICE_US"]);
    eprintln!("deadline: given up with the deadline reached {}, with little left {}, with the whole time {}, with little left and a 900 us threshold {}", given[0], given[1], given[2], given[3]);
    assert!(given[0] > 0, "notes give way when the callback reaches its deadline");
    // Where the machine held two of four blocks as long as the time they had left, giving a note up is the rule at work on the
    // machine, and that run is not checked.
    if !heavy_reached {
        assert_eq!(given[1], 0, "none while it keeps within it, however little is left");
    }
    if !ample_reached {
        assert_eq!(given[2], 0, "none while it keeps within it, with the whole time");
    }
    assert!(given[3] > 0, "a profile's threshold gives notes up with that little left");
    Ok(())
}
