// SPDX-License-Identifier: AGPL-3.0-or-later
//! voice_importance.cpp, voice_budget_draft1.cpp and voice_extension.cpp on the Rust engine's Graph alone: oscairn.voice-budget
//! (RFC 0018, RFC 0046's importance report). A plugin's report lists the voices it would give up first; the Basic Synth keeps
//! one pool across the sounds of a Performance change; a plugin with elements before notes gives its elements up before its
//! notes; drafts 1 and 2 of the extension both keep the voice budget, in the engine and through a worker.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_clap_sys::oscairn_voice_budget_context_t as Context;
use oscairn_engine_core::Event;

const FRAMES: usize = 64;
const SELECTED: u32 = u32::MAX; // OSCAIRN_VOICE_BUDGET_SELECTED
const MONO: u8 = 1;

fn one(g: &mut GraphRig, plugin: &str) -> Res<u32> {
    let n = g.graph.add(plugin, "")?;
    g.feed(n, None)?;
    g.wire(n, 0xFFFF_FFFF)?;
    g.commit()?;
    Ok(n)
}
fn ctx(context: u32, limit: u32, flags: u8) -> Context {
    Context { context, limit, reserve: 0, priority: 0, flags }
}
fn host(g: &GraphRig, n: u32) -> &oscairn_engine_core::pool::Host {
    &g.graph.node(n).expect("the node is there").host
}
/// Blocks of silence, then the events of each as a block of its own.
fn blocks(g: &mut GraphRig, count: usize) {
    for _ in 0..count {
        assert!(g.block(FRAMES, &[]).0, "rendered");
    }
}
fn send(g: &mut GraphRig, e: Event) {
    assert!(g.block(FRAMES, &[e]).0, "rendered");
}
fn describe(v: &[(u8, f32, bool)]) -> String {
    v.iter().map(|(t, l, _)| format!("{t}@{} ", l.round() as i32)).collect()
}

/// The Basic Synth's importance report, in the engine's process and in a worker (the report crosses the worker's shared block).
fn importance(worker: &str) -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("voice-importance")?;
    place(worker, 0);
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("50000"));
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let s = one(&mut g, &synth)?;
    assert!(host(&g, s).voice_budget() && host(&g, s).in_worker() != worker.is_empty(), "the Basic Synth offers oscairn.voice-budget, in a worker when asked");
    // No reserve, so held voices are listed too; no limit yet.
    let mut limits = [ctx(SELECTED, 0, 0)];
    host(&g, s).set_voice_limits(0, &limits);
    send(&mut g, Event::note(true, 40, 0.3, 0, 0, 0));
    send(&mut g, Event::note(true, 43, 0.3, 0, 0, 0)); // held, soft
    send(&mut g, Event::midi(0xb0, 64, 127, 0)); // the pedal down
    for (k, v) in [(60, 0.9), (64, 0.6), (67, 1.0)] {
        send(&mut g, Event::note(true, k, v, 0, 0, 0));
        send(&mut g, Event::note(false, k, 0.0, 0, 0, 0));
    }
    send(&mut g, Event::note(true, 72, 0.05, 0, 0, 0)); // struck just now, very soft
    let lists = g.importance(s);
    assert_eq!(lists.len(), 1, "one context listed");
    assert!(lists[0].voices == 6 && lists[0].least.len() == 6, "six voices listed: {}, {}", lists[0].voices, lists[0].least.len());
    let last = lists[0].least[5];
    assert!(last.0 == 2 && last.2, "the key just struck ranks above every other held key: tier {}", last.0);
    send(&mut g, Event::note(false, 72, 0.0, 0, 0, 0)); // the soft key let go (pedaled now)
    blocks(&mut g, 60); // 80 ms on, none is just struck
    let before = g.importance(s).remove(0);
    assert!(before.voices == 6 && before.least.len() == 6, "six voices: {}", before.voices);
    let seen = describe(&before.least);
    for w in before.least.windows(2) {
        assert!(w[0].0 < w[1].0 || (w[0].0 == w[1].0 && w[0].1 <= w[1].1 + 0.5), "ascending: {seen}");
    }
    assert!(before.least[4].0 == 2 && before.least[5].0 == 2, "the held keys last, though softer than the pedaled ones: {seen}");
    assert!(before.least[0].0 == 1 && before.least[3].0 == 1, "the four pedaled voices before them: {seen}");
    // Two fewer for its context: the two listed first go.
    limits[0].limit = before.voices - 2;
    host(&g, s).set_voice_limits(0, &limits);
    blocks(&mut g, 10);
    let after = g.importance(s).remove(0);
    let now = describe(&after.least);
    assert!(after.voices == 4 && after.least.len() == 4, "four voices left: {}: {now}", after.voices);
    for i in 0..4 {
        assert!(after.least[i].0 == before.least[i + 2].0 && (after.least[i].1 - before.least[i + 2].1).abs() < 1.5, "the list less its first two: was {seen}, now {now}");
    }
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    Ok(())
}
#[test]
fn the_importance_report_lists_voices_in_the_order_the_synth_gives_them_up() -> Res {
    importance("")
}
#[test]
fn the_importance_report_crosses_a_workers_shared_block() -> Res {
    let Some(worker) = std::env::var("OSCAIRN_VERSIONS_WORKER").ok().filter(|p| !p.is_empty()) else { return Ok(()) };
    importance(&worker)
}

/// An engine built as draft 1 (a four-entry table under draft 1's ID), a draft-2 table with importance null (a draft-1 engine
/// rebuilt against draft 2's header: taken as draft 1) and a full draft 2: each keeps its voice budget and its limit; only
/// draft 2 reports importance.
fn drafts(worker: &str) -> Res {
    let Some([voices]) = fixtures(["OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let _home = Home::new("voice-draft1")?;
    place(worker, 0);
    fixture_env("OSCAIRN_FIXTURE_VOICE_BUDGET", Some("1"));
    fixture_env("OSCAIRN_FIXTURE_VOICE_US", Some("1"));
    for mode in ["OSCAIRN_FIXTURE_DRAFT_1", "OSCAIRN_FIXTURE_NULL_IMPORTANCE", ""] {
        fixture_env("OSCAIRN_FIXTURE_DRAFT_1", None);
        fixture_env("OSCAIRN_FIXTURE_NULL_IMPORTANCE", None);
        if !mode.is_empty() {
            fixture_env(mode, Some("1"));
        }
        let name = if mode.is_empty() { "draft 2" } else { mode };
        let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
        let s = one(&mut g, &voices)?;
        assert!(host(&g, s).voice_budget(), "{name}: the voice budget is kept");
        for k in [60, 62, 64, 65] {
            send(&mut g, Event::note(true, k, 0.8, 0, 0, 0));
        }
        blocks(&mut g, 4);
        assert_eq!(g.voice_report(s).0, 4, "{name}: four voices");
        let reported = g.importance(s).len();
        assert_eq!(reported, usize::from(mode.is_empty()), "{name}: importance lists {reported}");
        host(&g, s).set_voice_limits(2, &[ctx(SELECTED, 0, 0)]);
        blocks(&mut g, 10);
        assert_eq!(g.voice_report(s).0, 2, "{name}: keeps to a limit of two");
    }
    for name in ["OSCAIRN_FIXTURE_DRAFT_1", "OSCAIRN_FIXTURE_NULL_IMPORTANCE", "OSCAIRN_FIXTURE_VOICE_BUDGET", "OSCAIRN_FIXTURE_VOICE_US"] {
        fixture_env(name, None);
    }
    Ok(())
}
#[test]
fn draft_1_and_a_null_importance_keep_the_voice_budget_without_a_report() -> Res {
    drafts("")
}
#[test]
fn the_drafts_hold_through_a_worker() -> Res {
    let Some(worker) = std::env::var("OSCAIRN_VERSIONS_WORKER").ok().filter(|p| !p.is_empty()) else { return Ok(()) };
    drafts(&worker)
}

/// The Basic Synth's one pool across the sounds of a Performance change: the outgoing sound rings out beside the incoming one in
/// one instance. Limited to six voices, a held mono key of the outgoing sound and the incoming sound's held notes survive, while
/// the outgoing sound's released voices are given up first, though they are the loudest; with fewer voices still, the incoming
/// sound gives up its own, though the mono key is the quietest.
#[test]
fn one_pool_two_sounds_across_a_performance_change() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("voice-extension")?;
    place("", 0);
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let s = one(&mut g, &synth)?;
    let h = host(&g, s);
    assert!(h.voice_budget() && h.honors_volume(), "the Basic Synth offers oscairn.voice-budget and honors volume expressions");
    let voices = |g: &GraphRig, id: u32| host(g, s).sound_contexts().iter().find(|c| c.id == id).map_or(0, |c| c.active_voices);
    // The outgoing sound (the default, 0): a soft held mono key and three loud released notes ringing.
    send(&mut g, Event::note(true, 36, 0.1, 0, 0, 0));
    for k in [60, 62, 64] {
        send(&mut g, Event::note(true, k, 1.0, 0, 0, 0));
        send(&mut g, Event::note(false, k, 0.0, 0, 0, 0));
    }
    blocks(&mut g, 40); // 53 ms: none of them just struck (RFC 0046 protects a voice's first 50 ms)
    // The incoming sound, selected on every channel: the default one retires.
    let next = host(&g, s).prepare_sound("Next", &[], "", "", "", "", "").map_err(|f| f.message)?;
    assert!(host(&g, s).select_sound(next, -1).map_err(|f| f.message)?, "the incoming sound selected");
    blocks(&mut g, 1);
    // Six voices for the instance; the outgoing sound plays mono, the incoming one is the part's.
    let limits = [ctx(0, 0, MONO), ctx(SELECTED, 0, 0)];
    host(&g, s).set_voice_limits(6, &limits);
    blocks(&mut g, 1);
    assert_eq!(voices(&g, 0), 4, "the outgoing sound holds its mono key and rings three released notes");
    for k in [72, 74] {
        send(&mut g, Event::note(true, k, 0.2, 0, 0, 0));
    }
    assert!(voices(&g, 0) == 4 && voices(&g, next) == 2, "six voices fit");
    for k in [76, 77, 79] {
        send(&mut g, Event::note(true, k, 0.2, 0, 0, 0));
    }
    blocks(&mut g, 4); // the 3 ms fades end
    assert_eq!(voices(&g, 0), 1, "the outgoing sound's released voices gave way, its held mono key did not");
    assert_eq!(voices(&g, next), 5, "the incoming sound's notes all sound");
    // Past that, the incoming sound gives up its own voice, never the held mono key.
    send(&mut g, Event::note(true, 81, 0.2, 0, 0, 0));
    blocks(&mut g, 4);
    assert!(voices(&g, 0) == 1 && voices(&g, next) == 5, "a seventh note takes the incoming sound's own voice: {} and {}", voices(&g, 0), voices(&g, next));
    // A lower limit, at the next block: the incoming sound's voices go, not the quieter mono key.
    host(&g, s).set_voice_limits(4, &limits);
    blocks(&mut g, 4);
    assert!(voices(&g, 0) == 1 && voices(&g, next) == 3, "within four, the held mono key stays: {} and {}", voices(&g, 0), voices(&g, next));
    host(&g, s).set_voice_limits(6, &limits);
    blocks(&mut g, 1);
    // The report: every note's loudness and voices.
    let (n, _, notes) = g.voice_report(s);
    assert!(n == 4 && notes.len() == 4, "four notes reported, a voice each");
    for (_, v, loudness) in notes {
        assert!(v == 1 && loudness > 0.0 && loudness <= 1.0, "each with its level now");
    }
    Ok(())
}

/// Elements before notes (the voice fixture, four voices a note, each half as loud as the one before, as an AWM2-class sound's
/// elements): under the shared budget the host limits its voices, and it drops its quietest elements, so every note still
/// sounds, and the host gives up none of its notes. Timed.
#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn elements_are_given_up_before_notes() -> Res {
    let Some([voices]) = fixtures(["OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let _home = Home::new("voice-elements")?;
    place("", 0);
    for (k, v) in [("OSCAIRN_FIXTURE_VOICE_US", "60"), ("OSCAIRN_FIXTURE_LAYERS", "4"), ("OSCAIRN_FIXTURE_VOICE_BUDGET", "1")] {
        fixture_env(k, Some(v));
    }
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let s = one(&mut g, &voices)?;
    g.graph.set_voice_budget(600.0);
    let mut still = Vec::new();
    for _ in 0..20 {
        let start = std::time::Instant::now();
        g.block(FRAMES, &[]);
        still.push(start.elapsed().as_secs_f64() * 1e6); // at rest, measured
    }
    still.sort_by(f64::total_cmp);
    // The voices' share is the same on every machine: 85% of 600 us (the soft limit) holds about 17 of the 32 voices eight notes
    // ask for, beside what a block costs with none (the trip to the engine's thread and back).
    let rest = g.graph.note_cost(s).unwrap_or_default().rest;
    g.graph.set_voice_budget(600.0 + rest / 0.85);
    let mut held_up = 0;
    let mut timed = |g: &mut GraphRig, events: &[Event]| {
        let most = still[still.len() / 2] + 30.0 * (f64::from(g.voice_report(s).0) + 4.0 * events.len() as f64); // each voice 30 us
        let start = std::time::Instant::now();
        g.block(FRAMES, events);
        let took = start.elapsed().as_secs_f64() * 1e6;
        held_up += i32::from(took > 1.25 * most + 50.0);
    };
    for k in 0..8 {
        timed(&mut g, &[Event::note(true, 60 + k, 1.0, 0, 0, 0)]);
        timed(&mut g, &[]);
    }
    for _ in 0..40 {
        timed(&mut g, &[]);
    }
    let (n, _, notes) = g.voice_report(s);
    let given = g.graph.note_cost(s).unwrap_or_default();
    eprintln!("layers: {n} voices for {} notes, {:.1} us a voice measured, {rest:.1} at rest, {held_up} blocks held up, {} notes faded and {} choked by the host", notes.len(), given.per_note, given.stolen, given.hard_chokes);
    for name in ["OSCAIRN_FIXTURE_VOICE_US", "OSCAIRN_FIXTURE_LAYERS", "OSCAIRN_FIXTURE_VOICE_BUDGET"] {
        fixture_env(name, None);
    }
    assert!(n <= 20, "its quietest elements gave way: {n} voices");
    // One or two held up do not move the lane's time (the median of five blocks); more are cost the budget answers with notes.
    if relaxed() && held_up > 2 {
        eprintln!("not checked: that no note went, the machine held up more than two blocks");
        return Ok(());
    }
    assert_eq!(notes.len(), 8, "every note still sounds");
    assert!(notes.iter().filter(|n| n.1 == 4).count() < 8, "elements dropped from notes, not notes from the sound");
    for (_, _, loudness) in &notes {
        assert!(*loudness > 0.9, "each note keeps its loudest element");
    }
    // Draft 2: the voices the host takes are those the plugin listed, given up by the plugin itself; none of its notes is faded or
    // choked from outside.
    assert!(g.graph.sounding(s) == 8 && given.hard_chokes == 0, "the host gave up none of its notes: {} held", g.graph.sounding(s));
    Ok(())
}
