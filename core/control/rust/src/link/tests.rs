// SPDX-License-Identifier: AGPL-3.0-or-later
//! Link over this computer's loopback, and the audio thread's side of it. Each test's sessions meet those of the others'
//! and of any Link app that is on here, so what needs a network of its own is in peer/tests.rs.
#![allow(clippy::unwrap_used)]

use super::*;
use std::time::{Duration, Instant};

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn loopback() -> Option<String> {
    interfaces().into_iter().find(|(_, address)| address.is_loopback()).map(|(name, _)| name)
}

/// One at a time: they would join each other.
static ONE: Mutex<()> = Mutex::new(());

#[test]
fn two_links_meet_on_the_loopback_and_part() {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(lo) = loopback() else { return eprintln!("no loopback interface: skipped") };
    let clocks: [Arc<Clock>; 2] = Default::default();
    let a = Link::new(clocks[0].clone(), 101.0, vec![lo.clone()], true).unwrap();
    std::thread::sleep(Duration::from_secs(1)); // the older
    let b = Link::new(clocks[1].clone(), 140.0, vec![lo, "no such interface".into()], true).unwrap();
    until("they meet", || a.peers() > 0 && b.peers() > 0 && (a.tempo() - b.tempo()).abs() < 0.001); // sent in whole microseconds a beat
    assert!((b.tempo() - 101.0).abs() < 0.001, "the older one's");
    let apart = || {
        let (Some(x), Some(y)) = (clocks[0].read(), clocks[1].read()) else { return i64::MAX };
        (x.zero - y.zero).abs()
    };
    assert!(apart() < 1000, "one clock: {} us apart", apart());
    assert!(!b.found(60.0) && (b.tempo() - 101.0).abs() < 0.001, "what is opened among others plays at their tempo");
    b.set_tempo(87.5);
    assert!((clocks[1].read().unwrap().bpm - 87.5).abs() < 1e-9, "told to the audio thread at once");
    until("the tempo comes over", || (a.tempo() - 87.5).abs() < 0.001);
    until("and the beat", || apart() < 1000);
    a.set_playing(true);
    until("the start comes over", || b.take_heard() == Some(true));
    // Chosen no more: gone at once, with a goodbye.
    b.set_interfaces(Vec::new());
    until("it left", || b.peers() == 0);
    drop(a);
    assert_eq!(clocks[0].read(), Some(Reading::default()), "off");
}

#[test]
fn an_interface_that_is_not_there_opens_nothing() {
    let clock = Arc::<Clock>::default();
    let link = Link::new(clock.clone(), 120.0, vec!["no such interface".into()], false).unwrap();
    until("the first look", || clock.read().is_some_and(|r| r.bpm == 120.0));
    assert!(link.found(99.0) && link.tempo() == 99.0, "alone, its own");
    assert!(lock(&link.net).open.is_empty());
}

#[test]
fn a_reading_is_never_torn() {
    let clock = Arc::<Clock>::default();
    let (writer, stop) = (clock.clone(), Arc::new(AtomicBool::new(false)));
    let stopped = stop.clone();
    let thread = std::thread::spawn(move || {
        let mut n = 0i64;
        while !stopped.load(Relaxed) {
            n += 1;
            writer.write(Reading { bpm: n as f64, zero: n, peers: n as u32 });
            (0..200).for_each(|_| std::hint::spin_loop());
        }
    });
    let mut seen = 0;
    until("readings", || {
        for r in (0..1000).filter_map(|_| clock.read()) {
            assert!(r.bpm == r.zero as f64 && r.peers == r.zero as u32, "{r:?}");
            seen += 1;
        }
        seen > 10_000
    });
    stop.store(true, Relaxed);
    thread.join().unwrap();
}

/// Blocks whose callback comes up to 0.2 ms late, on a device 60 ppm fast, are played to the session within 0.25 ms, without
/// a jump where the system held a callback up for 12 ms and the next ones caught up. A gap in the audio is followed.
#[test]
fn blocks_are_played_to_the_session() {
    let clock = Arc::<Clock>::default();
    let (bpm, zero) = (123.0, 777_000_000);
    clock.write(Reading { bpm, zero, peers: 1 });
    let (rate, frames) = (48000.0, 128);
    let mut transport = Transport::new(rate, 120.0);
    let mut follower = Follower::new(clock.clone());
    let mut seed = 3u64;
    let (mut started, mut worst, mut last) = (false, 0f64, 0.0);
    for i in 0..40_000 {
        let heard = 900e9 + f64::from(i * frames) * 1e9 / rate * (1.0 - 60e-6);
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let heard = heard + if i >= 30_000 { 5e6 } else { 0.0 }; // blocks were lost
        let held = 12e6 - f64::from(i % 700) * f64::from(frames) * 1e9 / rate;
        let late = held.max((seed >> 33) as f64 % 200_000.0);
        follower.block(&mut transport, true, (heard + late) as i64, frames as u32);
        if (30_000..30_100).contains(&i) {
            last = 0.0;
        } else if transport.playing() && i > 2000 {
            started = true;
            let now = transport.current();
            let beats = now.song_pos_beats as f64 / clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR as f64;
            let session = (heard - zero as f64 * 1e3) / 60e9 * bpm;
            let off = (beats - session + 2.0).rem_euclid(4.0) - 2.0;
            worst = worst.max(off.abs() * 60e6 / bpm);
            let step = beats - last - f64::from(frames) / rate * bpm / 60.0;
            assert!(last == 0.0 || step.abs() < 2e-6, "block {i} jumps {step} beats");
            last = beats;
        }
        transport.advance(frames as u32);
    }
    assert!(started && worst < 250.0, "{worst} us off");
    // The bar it says it starts is the session's.
    let beat = 60e6 / bpm;
    let into = ((clock.bar.load(Relaxed) - zero) as f64).rem_euclid(4.0 * beat);
    assert!(into.min(4.0 * beat - into) < 250.0, "{into}");
    // No time given, another clock followed, or Link off: the transport's own again.
    for (follow, at) in [(true, 0), (false, 1_000_000_000_000)] {
        follower.block(&mut transport, follow, at, 128);
        assert_eq!(clock.bar.load(Relaxed), 0);
    }
    follower.block(&mut transport, true, 1_000_000_000_000, 128);
    transport.rewind();
    follower.block(&mut transport, true, 1_000_002_666_667, 128);
    assert!(!transport.playing(), "it waits for the bar");
    clock.write(Reading::default());
    follower.block(&mut transport, true, 1_000_005_333_333, 128);
    assert!(transport.playing() && transport.current().song_pos_beats == 0);
}
