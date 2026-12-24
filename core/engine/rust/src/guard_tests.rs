// SPDX-License-Identifier: AGPL-3.0-or-later
//! core_recovery.cpp, core_pool.cpp and core_importance.cpp: the guard's and the voice budget's rules (RFC 0045, RFC 0046), driven
//! through the core's C interface (lib.rs's rust_core_*) with the plugins modeled so every block is a function of its voices (no
//! clock). Beside the code they exercise: budget.rs's limits, notes.rs's routing and run.rs's callers.
#![allow(unsafe_code, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
use crate::budget::Activity;
use crate::notes::{Key, Timing};
use crate::route::Zones;
use crate::*;
use clap_sys::events::{clap_event_header, clap_event_note, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON};

pub(crate) const FRAMES: u32 = 128;
/// Host::maxProcessEvents.
pub(crate) const MAX_PROCESS_EVENTS: usize = 2 * 512 + 1 + 32;

pub(crate) fn from<T: Copy>(x: &T) -> Event {
    const { assert!(size_of::<T>() <= 64) };
    let mut e = Event::default();
    // SAFETY: T is plain old data of at most 64 bytes, e holds that many.
    unsafe { std::ptr::copy_nonoverlapping(std::ptr::from_ref(x).cast::<u8>(), e.0.as_mut_ptr(), size_of::<T>()) };
    e
}
pub(crate) fn note(kind: u16, key: i16, channel: i16, velocity: f64) -> Event {
    let header = clap_event_header { size: size_of::<clap_event_note>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: kind, flags: 0 };
    from(&clap_event_note { header, note_id: -1, port_index: 0, channel, key, velocity })
}
pub(crate) fn keys_of(events: &[Event], sources: &[i16]) -> Vec<Key> {
    events.iter().enumerate().map(|(i, e)| Key { time: 0, order: i as u32, event: Shared::new(e), source: sources.get(i).copied().unwrap_or(0), tag: 0xff, after_notes: false }).collect()
}
pub(crate) fn finish(took: f32, own_voices: bool, honors_volume: bool, missed: bool, voices: u32, voice_cost: f64) -> oscairn_finish {
    oscairn_finish {
        took,
        processed: true,
        reset: false,
        missed,
        own_voices,
        honors_volume,
        voices,
        voice_cost,
        notes: std::ptr::null(),
        note_count: 0,
        sent: std::ptr::null(),
        sent_count: 0,
        importance: std::ptr::null(),
        importance_count: 0,
        contexts: std::ptr::null(),
        context_count: 0,
        cpu: 0.0,
        wait: 0.0,
    }
}

struct Run {
    limit: Vec<u32>,
    voices: Vec<u32>,
    lost: Vec<bool>,
    unfit: u64,
}
/// blocks: how long; overloaded: whether block b is in the overload; over: the voices that fit in it; every: one block in this
/// many loses then (1: each; more: sparse losses, as a chain near the callback's deadline loses them).
fn run(blocks: u32, overloaded: impl Fn(u32) -> bool, over: u32, every: u32) -> Run {
    // SAFETY: the calls below follow engine_core.h: one at a time, every pointer live for the notes' life.
    unsafe {
        let route = rust_core_route_new(1, 1, 256);
        let activity = Activity::default();
        activity.seed_rest.set(20.0);
        activity.seed_note.set(50.0);
        let zones = Zones::default();
        let source = oscairn_source { route, zones: &zones, peers: std::ptr::null(), peer_count: 0, channel: -1, draining: false, from: 0 };
        let step = oscairn_step {
            activity: std::ptr::from_ref(&activity).cast_mut(),
            sources: &source,
            source_count: 1,
            contexts: std::ptr::null(),
            context_count: 0,
            lane: 0,
            in_process: false,
            late_lane: false,
            next: std::ptr::null(),
            next_count: 0,
            host: std::ptr::null(),
            id: 0,
            harmony: 0,
            lane_routes: std::ptr::null(),
            lane_route_count: 0,
            lanes_in: false,
            may_rest: false,
        };
        let mut budgeted = false;
        let notes = rust_core_notes_new(&step, 1, 1, &mut budgeted);
        let timing = Timing { budget: -1.0, period: 2666.67, deadline: 2266.67, allowance: 1333.33, cores: 1.0, quiet_after: 96000, low_slack: 0.0 };
        let mut merged = vec![Event::default(); MAX_PROCESS_EVENTS];
        let (mut id, mut r) = (0u32, Run { limit: Vec::new(), voices: Vec::new(), lost: Vec::new(), unfit: 0 });
        for b in 0..blocks {
            rust_core_notes_begin(notes, &timing);
            let mut input = Vec::new();
            if b == 0 {
                (0..16).for_each(|k| input.push(note(CLAP_EVENT_NOTE_ON, 48 + k, 0, 0.8)));
            } else if b % 4 == 0 {
                let k = 48 + (b / 4 % 16) as i16;
                input.push(note(CLAP_EVENT_NOTE_OFF, k, 0, 0.8));
                input.push(note(CLAP_EVENT_NOTE_ON, k, 0, 0.8));
            }
            let mut keys = keys_of(&input, &[]);
            let mut overflow = false;
            rust_core_notes_route(notes, 0, keys.as_mut_ptr(), keys.len() as u32, FRAMES, &mut id, merged.as_mut_ptr(), merged.len() as u32, std::ptr::null_mut(), &mut overflow);
            let live = rust_core_route_live(route);
            let limit = activity.voice_limit.load(Relaxed);
            let voices = if limit != 0 { live.min(limit) } else { live }; // the plugin keeps within its limit
            let lost = overloaded(b) && voices > over && b % every == 0;
            let f = finish(20.0 + 50.0 * voices as f32, true, true, lost, voices, 50.0);
            rust_core_notes_finish(notes, 0, &f);
            activity.voice_limit.store(rust_core_notes_voice_limit(notes, 0, voices, std::ptr::null_mut(), 0), Relaxed);
            rust_core_notes_end(notes, 2266.67 - f.took); // the callback's slack: its deadline less the plugin's block
            r.limit.push(activity.voice_limit.load(Relaxed));
            r.voices.push(voices);
            r.lost.push(lost);
        }
        r.unfit = activity.unfit.load(Relaxed);
        rust_core_notes_free(notes);
        rust_core_route_free(route);
        r
    }
}
fn count(v: &[bool], from: usize, to: usize) -> u32 {
    v.iter().take(to).skip(from).filter(|&&x| x).count() as u32
}
use std::sync::atomic::Ordering::Relaxed;

/// RFC 0045, 12k: the numbers the rule states: 8 healthy blocks for each voice back below the ceiling, a probe above it after 750,
/// each failed probe doubling that. A transient overload (10 voices fit from block 300 to 500): voices go during it; after it the
/// limit is back to at least the voices that fit less one within 150 blocks (0.4 s), past the voices that fit by probing within 1,600
/// (4.3 s), and every voice back by the end (5,000 blocks, the ceiling forgotten after 10 s healthy).
#[test]
fn a_transient_overload_is_recovered_from() {
    const RECOVERED: usize = 150; // 0.4 s
    const PROBED: usize = 1600; // 4.3 s
    const FIT: u32 = 10;
    let r = run(5000, |b| (300..500).contains(&b), FIT, 1);
    let before = r.voices[299];
    let least = r.voices[300..500].iter().copied().min().unwrap();
    let back = (500..5000).find(|&b| r.limit[b] + 1 >= FIT).map(|b| b - 500);
    let above = (500..5000).find(|&b| r.limit[b] > FIT).map(|b| b - 500);
    assert!(before > FIT, "more voices than fit in the overload before it: {before}");
    assert!(least <= FIT, "voices go in the overload: {least}");
    assert!(back.is_some_and(|b| b <= RECOVERED), "after it, the limit is back to its ceiling less one within {RECOVERED} blocks: {back:?}");
    assert!(above.is_some_and(|b| b <= PROBED), "and above it by probing within {PROBED} blocks: {above:?}");
    assert!(*r.limit.last().unwrap() >= 16, "until every voice is back, notes still held: {}", r.limit.last().unwrap());
    assert_eq!(count(&r.lost, 500, 5000), 0, "nothing lost once the overload is over");
}

/// Permanent: 8 voices fit from block 300 on, for 6,000 blocks (16 s): the limit settles under 9 and the blocks lost after the first
/// second of it stay few (one probe's losses each, the probes rare).
#[test]
fn a_permanent_overload_settles_at_the_voices_that_fit() {
    let r = run(6300, |b| b >= 300, 8, 1);
    let late = count(&r.lost, 675, 6300);
    assert!(*r.voices.last().unwrap() <= 8, "it settles at the voices that fit: {}", r.voices.last().unwrap());
    assert!(late <= 12, "probes lose few blocks: {late}");
}

/// Sparse: 8 voices fit and while more sound one block in 150 is lost (a chain near the callback's deadline): voices still go, losses
/// that far apart count, until they stop.
#[test]
fn sparse_losses_shed_voices_too_and_become_rare() {
    let r = run(11550, |b| b >= 300, 8, 150);
    assert!(*r.voices.last().unwrap() <= 8, "sparse losses shed voices too: {}", r.voices.last().unwrap());
    let late = count(&r.lost, 4050, 11550);
    assert!(late <= 8, "and the losses become rare: {late}");
}

/// Unfit: one block in 150 lost whatever sounds (the effects after it leave no room): down to one voice and held there, the blocks
/// lost with nothing left to give counted (unfit).
#[test]
fn a_chain_that_cannot_fit_holds_at_one_voice_and_is_counted() {
    let r = run(6300, |b| b >= 300, 0, 150);
    let least = r.voices[3000..6300].iter().copied().min().unwrap();
    assert!(*r.voices.last().unwrap() == 1 && least == 1, "down to one voice and held there: {}", r.voices.last().unwrap());
    assert!(r.unfit > 0, "the chain that cannot fit is counted");
}
