// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_timing_events.cpp on the Rust worker host (RFC 0045): the beat and a harmony every block, to a plugin that never asked for
//! them, cost a worker 2 events a block each that its host parses and drops. The engine's side of a worker does not send them to a
//! plugin whose host says it did not ask (wants_events), and goes on sending them to one that did. Told apart by invalid ones: a
//! plugin's host counts the events it drops as malformed before it knows whether the plugin asked, so an invalid beat or harmony
//! that reaches a host shows in its dropped events.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_clap_host::event::{Event, BEAT_SPACE, HARMONY_SPACE};
use oscairn_engine_core::{load_in_worker, placement_policy, WorkerPlugin};

const FRAMES: u32 = 128;
const BLOCKS: u32 = 20;

/// The plain-old-data event `v` as the 64 bytes of an event.
#[allow(unsafe_code)] // v's bytes, which fit
fn raw<T>(v: &T) -> Event {
    const { assert!(size_of::<T>() <= 64) };
    let mut e = Event::default();
    // SAFETY: T is plain old data of at most 64 bytes, and e.bytes holds that many.
    unsafe { std::ptr::copy_nonoverlapping(std::ptr::from_ref(v).cast::<u8>(), e.bytes.as_mut_ptr(), size_of::<T>()) };
    e
}
/// Blocks of silence into the plugin with an invalid beat and an invalid harmony in each; what its host dropped.
#[allow(unsafe_code)] // the host's process call on this one thread, the buffers its own
fn dropped(host: &WorkerPlugin) -> u64 {
    let header = |size: usize, space: u16, kind: u16| clap_sys::events::clap_event_header { size: size as u32, time: 0, space_id: space, type_: kind, flags: 0 };
    let beat = oscairn_clap_sys::oscairn_event_beat { header: header(size_of::<oscairn_clap_sys::oscairn_event_beat>(), BEAT_SPACE, oscairn_clap_sys::OSCAIRN_EVENT_BEAT as u16), beats: 0, tempo: f64::NAN }; // not a tempo
    // SAFETY: plain old data, all zeros valid.
    let mut harmony: oscairn_clap_sys::oscairn_event_harmony = unsafe { std::mem::zeroed() };
    harmony.header = header(size_of::<oscairn_clap_sys::oscairn_event_harmony>(), HARMONY_SPACE, oscairn_clap_sys::OSCAIRN_EVENT_HARMONY as u16);
    harmony.harmony.key_root = 99; // not a pitch class
    let events = [raw(&beat), raw(&harmony)];
    let (inputs, outputs) = (host.ports(true, |ps| ps.iter().map(|p| p.channels).sum::<u32>()), host.ports(false, |ps| ps.iter().map(|p| p.channels).sum::<u32>()));
    let input: Vec<Vec<f32>> = (0..inputs).map(|_| vec![0.0; FRAMES as usize]).collect();
    let mut output: Vec<Vec<f32>> = (0..outputs).map(|_| vec![0.0; FRAMES as usize]).collect();
    let in_pointers: Vec<*const f32> = input.iter().map(|c| c.as_ptr()).collect();
    let out_pointers: Vec<*mut f32> = output.iter_mut().map(|c| c.as_mut_ptr()).collect();
    for _ in 0..BLOCKS {
        // SAFETY: as many channels of FRAMES as the ports say, two events; this thread alone calls it.
        assert!(unsafe { host.process(in_pointers.as_ptr(), inputs, out_pointers.as_ptr(), outputs, FRAMES, events.as_ptr(), 2, std::ptr::null()) }, "rendered");
    }
    host.statistics().dropped_events
}

#[test]
fn the_beat_and_the_harmony_go_to_the_plugins_that_asked() -> Res {
    let Some([worker, normal, follower]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_FOLLOWER"]) else { return Ok(()) };
    let _home = Home::new("timing-events-wants")?;
    place(&worker, 0);
    let load = |path: &str, id: &str| load_in_worker(&placement_policy(), path, id, 48000.0, FRAMES, false, 0, None).map_err(|f| f.message);
    let (plain, follower) = (load(&normal, "org.kick.test.effect")?, load(&follower, "org.oscairn.test.follower")?);
    assert!(plain.worker_pid() > 0 && follower.worker_pid() > 0, "both in workers");
    assert_eq!(plain.wants_events(), 0, "the effect asked for neither");
    assert_eq!(follower.wants_events(), 3, "the follower asked for both");
    let (none, some) = (dropped(&plain), dropped(&follower));
    eprintln!("dropped by their hosts in {BLOCKS} blocks of an invalid beat and harmony: {none} for the effect, {some} for the follower");
    assert_eq!(none, 0, "nothing sent to a plugin that asked for neither");
    assert_eq!(some, u64::from(2 * BLOCKS), "both sent to a plugin that asked");
    Ok(())
}
