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

fn one_step(activity: &Activity, source: &oscairn_source) -> oscairn_step {
    oscairn_step {
        activity: std::ptr::from_ref(activity).cast_mut(),
        sources: source,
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
    }
}
const TIMING: Timing = Timing { budget: -1.0, period: 2666.67, deadline: 2266.67, allowance: 1333.33, cores: 1.0, quiet_after: 96000, low_slack: 0.0 };

/// A plugin in the engine's own process may report any cost: an infinite one must not price a note at infinity, which would
/// shed every note of the lane.
#[test]
fn an_infinite_voice_cost_is_bounded() {
    let activity = Activity::default();
    // SAFETY: the calls are made one at a time, every pointer live for the notes' life.
    unsafe {
        let route = rust_core_route_new(1, 1, 256);
        let zones = Zones::default();
        let source = oscairn_source { route, zones: &zones, peers: std::ptr::null(), peer_count: 0, channel: -1, draining: false, from: 0 };
        let step = one_step(&activity, &source);
        let mut budgeted = false;
        let notes = rust_core_notes_new(&step, 1, 1, &mut budgeted);
        rust_core_notes_begin(notes, &TIMING);
        rust_core_notes_finish(notes, 0, &finish(20.0, true, true, false, 0, f64::INFINITY));
        rust_core_notes_free(notes);
        rust_core_route_free(route);
    }
    assert!((0.0..=1e6).contains(&activity.note_now()), "{}", activity.note_now());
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
    // SAFETY: the calls below are made one at a time, every pointer live for the notes' life.
    unsafe {
        let route = rust_core_route_new(1, 1, 256);
        let activity = Activity::default();
        activity.seed_rest.set(20.0);
        activity.seed_note.set(50.0);
        let zones = Zones::default();
        let source = oscairn_source { route, zones: &zones, peers: std::ptr::null(), peer_count: 0, channel: -1, draining: false, from: 0 };
        let step = one_step(&activity, &source);
        let mut budgeted = false;
        let notes = rust_core_notes_new(&step, 1, 1, &mut budgeted);
        let mut merged = vec![Event::default(); MAX_PROCESS_EVENTS];
        let (mut id, mut r) = (0u32, Run { limit: Vec::new(), voices: Vec::new(), lost: Vec::new(), unfit: 0 });
        for b in 0..blocks {
            rust_core_notes_begin(notes, &TIMING);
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

/// core_pool.cpp (RFC 0045): the voices a part keeps when every plugin of a Performance renders in one worker (one lane for all) against
/// a worker each. Sick tines' shape: one shared instrument (no voice budget: the host fades its notes) of three sounds, 20 effects
/// after it and a master, the effects `effect` us a block each, the instrument 80 us and 40 us a voice. The sustain pedal down on each
/// sound's channel, six keys struck, then each sound strikes a key again every 375 blocks (1 s), so notes pile up under the pedal.
struct Pool {
    voices: Vec<u32>,
    least: Vec<u32>,
}
/// Three sounds' keys under the sustain pedal (core_pool and core_recovery's chain): the pedal down on each sound's channel and six keys
/// struck at block 0, then each sound strikes a key again every 375 blocks (1 s), staggered; with each event's source.
fn pedalled_input(b: u32) -> (Vec<Event>, Vec<i16>) {
    use clap_sys::events::{clap_event_midi, CLAP_EVENT_MIDI};
    let (mut input, mut src) = (Vec::new(), Vec::new());
    for c in 0..3i16 {
        if b == 0 {
            let header = clap_event_header { size: size_of::<clap_event_midi>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_MIDI, flags: 0 };
            input.push(from(&clap_event_midi { header, port_index: 0, data: [0xb0 | c as u8, 64, 127] }));
            for k in 0..6 {
                input.push(note(CLAP_EVENT_NOTE_ON, 48 + k, c, 0.8));
                input.push(note(CLAP_EVENT_NOTE_OFF, 48 + k, c, 0.8));
            }
        } else if (b + 125 * c as u32).is_multiple_of(375) {
            let k = 48 + (b / 375 % 6) as i16;
            input.push(note(CLAP_EVENT_NOTE_OFF, k, c, 0.8));
            input.push(note(CLAP_EVENT_NOTE_ON, k, c, 0.8));
            input.push(note(CLAP_EVENT_NOTE_OFF, k, c, 0.8));
        }
        while src.len() < input.len() {
            src.push(c);
        }
    }
    (input, src)
}
/// one_worker: every effect in the instrument's worker (one lane), else a worker each.
fn pool(blocks: u32, one_worker: bool, effect: f32) -> Pool {
    use clap_sys::events::{CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_END};
    const EFFECTS: u32 = 21;
    const CONTEXTS: usize = 3;
    let act: Vec<Activity> = (0..1 + EFFECTS as usize + CONTEXTS).map(|_| Activity::default()).collect();
    act[0].seed_rest.set(80.0);
    act[0].seed_note.set(40.0);
    (0..EFFECTS as usize).for_each(|e| act[1 + e].seed_rest.set(effect));
    let ptr = |i: usize| std::ptr::from_ref(&act[i]).cast_mut();
    // SAFETY: the calls below are made one at a time, every pointer live for the notes' life.
    unsafe {
        let zones = Zones::default();
        let routes: Vec<_> = (0..CONTEXTS).map(|_| rust_core_route_new(1, 1, 256)).collect();
        let sources: Vec<_> = (0..CONTEXTS)
            .map(|c| oscairn_source { route: routes[c], zones: &zones, peers: std::ptr::null(), peer_count: 0, channel: c as i16, draining: false, from: 0 })
            .collect();
        let contexts: Vec<_> = (0..CONTEXTS).map(|c| oscairn_context { channel: c as i16, activity: ptr(1 + EFFECTS as usize + c), id: 0 }).collect();
        let link = oscairn_link { step: 1, gain: 1.0 };
        let links: Vec<_> = (0..EFFECTS).map(|e| oscairn_link { step: e + 2, gain: 1.0 }).collect();
        let step = |activity, sources: *const oscairn_source, source_count, contexts: *const oscairn_context, context_count, lane, next: *const oscairn_link, next_count| oscairn_step {
            activity,
            sources,
            source_count,
            contexts,
            context_count,
            lane,
            in_process: false,
            late_lane: false,
            next,
            next_count,
            host: std::ptr::null(),
            id: 0,
            harmony: 0,
            lane_routes: std::ptr::null(),
            lane_route_count: 0,
            lanes_in: false,
            may_rest: false,
        };
        let mut steps = vec![step(ptr(0), sources.as_ptr(), CONTEXTS as u32, contexts.as_ptr(), CONTEXTS as u32, 0, &link, 1)];
        for (e, link) in links.iter().enumerate() {
            let more = e + 1 < EFFECTS as usize;
            let next = if more { link as *const oscairn_link } else { std::ptr::null() };
            steps.push(step(ptr(1 + e), std::ptr::null(), 0, std::ptr::null(), 0, if one_worker { 0 } else { 1 + e as u32 }, next, u32::from(more)));
        }
        let mut flags = [false; 64];
        let notes = rust_core_notes_new(steps.as_ptr(), steps.len() as u32, if one_worker { 1 } else { 1 + EFFECTS }, flags.as_mut_ptr());
        let timing = Timing { budget: -1.0, period: 2666.67, deadline: 2266.67, allowance: 1333.33, cores: 3.0, quiet_after: 96000, low_slack: 0.0 };
        let mut merged = vec![Event::default(); MAX_PROCESS_EVENTS];
        let mut heard = vec![0i16; merged.len()];
        let (mut id, mut r, mut ends) = (0u32, Pool { voices: Vec::new(), least: Vec::new() }, Vec::<Event>::new());
        for b in 0..blocks {
            rust_core_notes_begin(notes, &timing);
            let (input, src) = pedalled_input(b);
            let mut keys = keys_of(&input, &src);
            let mut overflow = false;
            let n = rust_core_notes_route(notes, 0, keys.as_mut_ptr(), keys.len() as u32, FRAMES, &mut id, merged.as_mut_ptr(), merged.len() as u32, heard.as_mut_ptr(), &mut overflow);
            let due = std::mem::take(&mut ends);
            for e in &merged[..n as usize] {
                let mut x: clap_event_note = std::ptr::read_unaligned(e.0.as_ptr().cast());
                if x.header.space_id == CLAP_CORE_EVENT_SPACE_ID && x.header.size == size_of::<clap_event_note>() as u32 && x.header.type_ == CLAP_EVENT_NOTE_CHOKE {
                    x.header.type_ = CLAP_EVENT_NOTE_END;
                    ends.push(from(&x));
                }
            }
            let live: Vec<u32> = routes.iter().map(|&rt| rust_core_route_live(rt)).collect();
            let voices: u32 = live.iter().sum();
            let took = 80.0 + 40.0 * voices as f32;
            let mut played = finish(took, false, true, false, 0, 0.0);
            played.sent = due.as_ptr();
            played.sent_count = due.len() as u32;
            rust_core_notes_finish(notes, 0, &played);
            for e in 0..EFFECTS {
                let mut none = false;
                rust_core_notes_route(notes, 1 + e, std::ptr::null_mut(), 0, FRAMES, &mut id, merged.as_mut_ptr(), merged.len() as u32, std::ptr::null_mut(), &mut none);
                rust_core_notes_finish(notes, 1 + e, &finish(effect, false, false, false, 0, 0.0));
            }
            rust_core_notes_end(notes, 2266.67 - took - effect * EFFECTS as f32 / if one_worker { 1.0 } else { EFFECTS as f32 });
            r.voices.push(voices);
            r.least.push(live.into_iter().min().unwrap());
        }
        rust_core_notes_free(notes);
        routes.into_iter().for_each(|rt| rust_core_route_free(rt));
        r
    }
}

/// The time of the effects beside the instrument in its worker is not its notes' to give up: the voices a part keeps with one worker
/// for everything are fewer as they cost more, and never none (the first second's sustain pedal aside, every sound holds a voice at
/// every block), where a worker each leaves them what the instrument alone fits.
#[test]
fn effects_in_the_instruments_worker_never_leave_a_sound_without_a_voice() {
    let mut before = u32::MAX;
    for effect in [7.0f32, 20.0, 40.0] {
        let (each, one) = (pool(3750, false, effect), pool(3750, true, effect));
        let fewest = one.least[375..3750].iter().copied().min().unwrap();
        assert!(fewest >= 1, "with every effect in one worker (each {effect} us) a sound is never left without a voice: {fewest}");
        // The comment's other half (not asserted by the C++ test): they are fewer as the effects cost more, and fewer than a worker each.
        assert!(one.voices[3000] < before.min(each.voices[3000]), "one worker leaves fewer voices as the effects cost more ({effect} us): {} after {before}", one.voices[3000]);
        before = one.voices[3000];
        assert!(each.voices[3000] >= 21, "a worker each leaves the instrument its voices (effects {effect} us): {}", each.voices[3000]);
    }
}

/// core_recovery.cpp's chain(): three sounds on one shared instrument (a plugin without oscairn.voice-budget: the host fades its notes) on
/// lane 0, into an effect on lane 1, as Sick tines' five parts on one FM instance into the effect workers. The callback's time is the
/// instrument's block (20 us and 30 us a voice) and the effects' (`effects` us a block, by block); with less than 150 us of its deadline
/// left the effect loses a block, by a chance of the shortfall over 600 us (a fixed seed): the losses on the downstream lane, the voices
/// on the upstream one.
struct Chain {
    voices: Vec<u32>,
    lost: Vec<bool>,
}
fn chain(blocks: u32, effects: impl Fn(u32) -> f32) -> Chain {
    use clap_sys::events::{CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_END};
    let act: Vec<Activity> = (0..5).map(|_| Activity::default()).collect(); // the instrument, the effect, three contexts'
    act[0].seed_rest.set(20.0);
    act[0].seed_note.set(30.0);
    act[1].seed_rest.set(300.0);
    let ptr = |i: usize| std::ptr::from_ref(&act[i]).cast_mut();
    // SAFETY: the calls below are made one at a time, every pointer live for the notes' life.
    unsafe {
        let zones = Zones::default();
        let routes: Vec<_> = (0..3).map(|_| rust_core_route_new(1, 1, 256)).collect();
        let sources: Vec<_> = (0..3).map(|c| oscairn_source { route: routes[c], zones: &zones, peers: std::ptr::null(), peer_count: 0, channel: c as i16, draining: false, from: 0 }).collect();
        let contexts: Vec<_> = (0..3).map(|c| oscairn_context { channel: c as i16, activity: ptr(2 + c), id: 0 }).collect();
        let link = oscairn_link { step: 1, gain: 1.0 };
        let step = |activity, sources: *const oscairn_source, source_count, contexts: *const oscairn_context, context_count, lane, next: *const oscairn_link, next_count| oscairn_step {
            activity,
            sources,
            source_count,
            contexts,
            context_count,
            lane,
            in_process: false,
            late_lane: false,
            next,
            next_count,
            host: std::ptr::null(),
            id: 0,
            harmony: 0,
            lane_routes: std::ptr::null(),
            lane_route_count: 0,
            lanes_in: false,
            may_rest: false,
        };
        let steps = [step(ptr(0), sources.as_ptr(), 3, contexts.as_ptr(), 3, 0, &link, 1), step(ptr(1), std::ptr::null(), 0, std::ptr::null(), 0, 1, std::ptr::null(), 0)];
        let mut flags = [false; 2];
        let notes = rust_core_notes_new(steps.as_ptr(), 2, 2, flags.as_mut_ptr());
        let timing = Timing { budget: -1.0, period: 2666.67, deadline: 2266.67, allowance: 1333.33, cores: 2.0, quiet_after: 96000, low_slack: 0.0 };
        let mut merged = vec![Event::default(); MAX_PROCESS_EVENTS];
        let mut heard = vec![0i16; merged.len()];
        let (mut id, mut seed, mut r, mut ends) = (0u32, 12345u64, Chain { voices: Vec::new(), lost: Vec::new() }, Vec::<Event>::new());
        let mut chance = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for b in 0..blocks {
            rust_core_notes_begin(notes, &timing);
            let (input, src) = pedalled_input(b);
            let mut keys = keys_of(&input, &src);
            let mut overflow = false;
            let n = rust_core_notes_route(notes, 0, keys.as_mut_ptr(), keys.len() as u32, FRAMES, &mut id, merged.as_mut_ptr(), merged.len() as u32, heard.as_mut_ptr(), &mut overflow);
            // The plugin: a note choked (a fade's end) ends the next block; every other note sounds on under the pedal.
            let due = std::mem::take(&mut ends);
            for e in &merged[..n as usize] {
                let mut x: clap_event_note = std::ptr::read_unaligned(e.0.as_ptr().cast());
                if x.header.space_id == CLAP_CORE_EVENT_SPACE_ID && x.header.size == size_of::<clap_event_note>() as u32 && x.header.type_ == CLAP_EVENT_NOTE_CHOKE {
                    x.header.type_ = CLAP_EVENT_NOTE_END;
                    ends.push(from(&x));
                }
            }
            let voices: u32 = routes.iter().map(|&rt| rust_core_route_live(rt)).sum();
            let took = 20.0 + 30.0 * voices as f32;
            let mut played = finish(took, false, true, false, 0, 0.0);
            played.sent = due.as_ptr();
            played.sent_count = due.len() as u32;
            rust_core_notes_finish(notes, 0, &played);
            let mut none = false;
            rust_core_notes_route(notes, 1, std::ptr::null_mut(), 0, FRAMES, &mut id, merged.as_mut_ptr(), merged.len() as u32, std::ptr::null_mut(), &mut none);
            let slack = 2266.67 - took - effects(b);
            let lost = slack < 150.0 && chance() < f64::from((150.0 - slack) / 600.0);
            rust_core_notes_finish(notes, 1, &finish(effects(b), false, false, lost, 0, 0.0));
            rust_core_notes_end(notes, slack);
            r.voices.push(voices);
            r.lost.push(lost);
        }
        rust_core_notes_free(notes);
        routes.into_iter().for_each(|rt| rust_core_route_free(rt));
        r
    }
}

/// The pedalled chain: effects of 1,900 us leave room for 6 voices across three sounds, for 75 s; then 500 us for 25 s. Settled within 15 s,
/// then 60 s with keys struck again and no block lost; and the voices come back when the effects' load falls.
#[test]
fn a_pedalled_chain_settles_and_gets_its_voices_back_when_the_effects_ease() {
    let r = chain(37500, |b| if b < 28125 { 1900.0 } else { 500.0 });
    let settled = (0..28125).rev().find(|&b| r.lost[b]).unwrap_or(0);
    eprintln!("chain: last block lost {settled} ({:.1} s), voices at 75 s {}, at the end {}", settled as f64 / 375.0, r.voices[28124], r.voices.last().unwrap());
    assert!(settled < 5625, "settled within 15 s, then 60 s with keys struck again and no block lost: last lost at {settled}");
    assert!(r.voices.last().unwrap() > &(r.voices[28124] + 5), "and voices come back when the effects' load falls: {}", r.voices.last().unwrap());
}
