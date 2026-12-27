// SPDX-License-Identifier: AGPL-3.0-or-later
//! Peers on a made-up network: each its own clock, every message late by some time either way.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use std::cell::Cell;

const BAR: i64 = 4_000_000;
const GROUP_PORT: u16 = 20808;

thread_local!(static NEXT: Cell<u8> = const { Cell::new(0) });
fn next_id() -> Id {
    NEXT.with(|n| {
        n.set(n.get() + 1);
        [n.get(); 8]
    })
}

struct Node {
    link: Option<Link>, // none: switched off
    address: Ipv4Addr,
    zero: i64, // its clock when the world began
}

struct World {
    now: i64,
    seed: u64,
    delay: (i64, i64), // a message takes this long, and up to this much more
    nodes: Vec<Node>,
    flying: Vec<(i64, Packet)>,
}

impl World {
    /// Peers whose clocks began `zeros` apart, switched off.
    fn new(zeros: &[i64], delay: (i64, i64)) -> World {
        let nodes = zeros.iter().enumerate().map(|(i, &zero)| Node { link: None, address: Ipv4Addr::new(10, 0, 0, i as u8 + 1), zero }).collect();
        World { now: 0, seed: 1, delay, nodes, flying: Vec::new() }
    }
    fn on(&mut self, i: usize, bpm: f64) {
        let (now, address) = (self.clock(i), self.nodes[i].address);
        let mut link = Link::new(bpm, now, next_id);
        link.open(address, SocketAddrV4::new(address, 2000), now);
        self.nodes[i].link = Some(link);
    }
    fn clock(&self, i: usize) -> i64 {
        self.nodes[i].zero + self.now
    }
    fn link(&mut self, i: usize) -> &mut Link {
        self.nodes[i].link.as_mut().unwrap()
    }
    fn act(&mut self, i: usize, what: impl FnOnce(&mut Link, i64)) {
        let now = self.clock(i);
        what(self.link(i), now);
    }
    /// A tenth of a millisecond at a time.
    fn run(&mut self, micros: i64) {
        let end = self.now + micros;
        while self.now < end {
            self.now += 100;
            for i in 0..self.nodes.len() {
                let now = self.clock(i);
                let Some(link) = &mut self.nodes[i].link else { continue };
                link.tick(now);
                for p in std::mem::take(&mut link.out) {
                    self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    let late = self.delay.0 + if self.delay.1 > 0 { (self.seed >> 33) as i64 % self.delay.1 } else { 0 };
                    self.flying.push((self.now + late, p));
                }
            }
            let (due, flying) = std::mem::take(&mut self.flying).into_iter().partition(|(at, _)| *at <= self.now);
            self.flying = flying;
            for (_, p) in due {
                let from = SocketAddrV4::new(p.interface, if p.socket == Socket::Ping { 2000 } else { 1000 });
                for i in 0..self.nodes.len() {
                    let (now, address) = (self.clock(i), self.nodes[i].address);
                    let Some(link) = self.nodes[i].link.as_mut().filter(|_| address != p.interface) else { continue };
                    if p.to.port() == GROUP_PORT || (*p.to.ip() == address && p.to.port() == 1000) {
                        link.discovered(address, from, &p.bytes, now);
                    } else if *p.to.ip() == address {
                        link.pinged(address, from, &p.bytes, now);
                    }
                }
            }
        }
    }
    /// How far into its bar a peer is, in microseconds.
    fn phase(&mut self, i: usize) -> f64 {
        let now = self.clock(i);
        let link = self.link(i);
        let beat = 60e6 / link.bpm();
        ((now - link.beat_zero()) as f64).rem_euclid(4.0 * beat)
    }
    /// How far two peers' bars are apart, in microseconds.
    fn apart(&mut self, a: usize, b: usize) -> f64 {
        let bar = 240e6 / self.link(a).bpm();
        let d = (self.phase(a) - self.phase(b)).rem_euclid(bar);
        d.min(bar - d)
    }
}

const FAR: i64 = 987_654_321_012; // eleven days

#[test]
fn a_newcomer_takes_the_older_sessions_tempo_and_bars() {
    let mut w = World::new(&[5_000, FAR], (300, 400));
    w.on(0, 100.0);
    w.run(2_345_678);
    w.on(1, 140.0);
    w.run(3 * SECOND);
    assert_eq!((w.link(0).peers(), w.link(1).peers()), (1, 1));
    assert_eq!((w.link(0).bpm(), w.link(1).bpm()), (100.0, 100.0));
    assert!(w.apart(0, 1) < 100.0, "{} us apart", w.apart(0, 1));
    // The other way round it is the same one that holds.
    let mut w = World::new(&[5_000, FAR], (300, 400));
    w.on(1, 140.0);
    w.run(2_345_678);
    w.on(0, 100.0);
    w.run(3 * SECOND);
    assert!((w.link(0).bpm() - 140.0).abs() < 0.001 && w.link(1).bpm() == 140.0, "a beat is whole microseconds on the network");
    assert!(w.apart(0, 1) < 100.0);
}

/// The gate of RFC 0012 step 3, on a slow and uneven network: three peers within 1 ms.
#[test]
fn three_peers_stay_within_a_millisecond_through_tempo_changes() {
    let mut w = World::new(&[0, FAR, -FAR], (500, 3000));
    for i in 0..3 {
        w.on(i, 90.0 + 10.0 * i as f64);
        w.run(700_000);
    }
    w.run(3 * SECOND);
    for (who, bpm) in [(2, 133.0), (0, 61.7), (1, 174.0), (1, 999.0), (2, 20.0)] {
        let before = w.phase(who) * w.link(who).bpm();
        w.act(who, |l, now| l.set_tempo(bpm, now));
        let after = w.phase(who) * w.link(who).bpm();
        assert!((before - after).abs() < 60.0 * 1000.0, "the beat stays where it is: {before} {after}");
        w.run(SECOND);
        for i in 0..3 {
            assert!((w.link(i).bpm() - bpm).abs() < 0.01, "{who} set {bpm}, {i} has {}", w.link(i).bpm());
        }
        assert!(w.apart(0, 1) < 1000.0 && w.apart(1, 2) < 1000.0, "{} {}", w.apart(0, 1), w.apart(1, 2));
    }
}

#[test]
fn sessions_as_old_as_each_other_become_one() {
    let mut w = World::new(&[0, 77], (300, 100));
    w.on(0, 100.0);
    w.on(1, 140.0);
    w.run(3 * SECOND);
    let (ids, sessions) = ([w.link(0).id, w.link(1).id], [w.link(0).session, w.link(1).session]);
    assert_eq!(sessions, [ids[0].min(ids[1]); 2], "the lower ID holds");
}

#[test]
fn a_peer_that_goes_is_gone_with_or_without_a_goodbye() {
    for goodbye in [true, false] {
        let mut w = World::new(&[0, 0], (300, 0));
        w.on(0, 100.0);
        w.run(SECOND);
        w.on(1, 100.0);
        w.run(3 * SECOND);
        assert_eq!(w.link(1).peers(), 1);
        let phase = w.phase(1);
        if goodbye {
            w.act(0, |l, now| l.close(Ipv4Addr::new(10, 0, 0, 1), now));
            w.run(1000);
        } else {
            w.nodes[0].link = None;
            w.run(4 * SECOND);
            assert_eq!(w.link(1).peers(), 1, "silent for less than its time");
            w.run(5 * SECOND);
        }
        assert_eq!(w.link(1).peers(), 0, "goodbye: {goodbye}");
        let passed = if goodbye { 1000 } else { 9 * SECOND };
        let bar = 2_400_000.0;
        let off = (w.phase(1) - phase - passed as f64).rem_euclid(bar);
        assert!(off.min(bar - off) < 10.0, "alone it plays on in time");
        let (id, session) = (w.link(1).id, w.link(1).session);
        assert_eq!(id, session, "in a session of its own");
    }
}

#[test]
fn start_and_stop_go_to_those_who_share_them() {
    let mut w = World::new(&[0, FAR, 5], (300, 100));
    for i in 0..3 {
        w.on(i, 120.0);
        w.run(SECOND);
    }
    w.run(3 * SECOND);
    w.act(0, |l, now| l.set_playing(true, now));
    w.run(SECOND);
    assert_eq!(w.link(1).take_heard(), None, "neither shares");
    w.link(0).set_sync(true);
    w.link(1).set_sync(true);
    for playing in [true, false, true] {
        w.act(0, |l, now| l.set_playing(playing, now));
        w.run(SECOND);
        assert_eq!(w.link(1).take_heard(), Some(playing));
        assert_eq!(w.link(1).take_heard(), None, "said once");
        assert_eq!((w.link(0).take_heard(), w.link(2).take_heard()), (None, None), "not to itself, nor to one that does not share");
    }
}

/// Alone, the bars are ours; with a peer, the session's.
#[test]
fn bars_are_aligned_only_while_alone() {
    let mut w = World::new(&[FAR, 0], (300, 0));
    w.on(0, 120.0);
    for (start, bar) in [(123_456, BAR), (-9_000_000, BAR), (1_900_000, 3_000_000)] {
        let before = w.link(0).timeline.beats;
        let at = w.clock(0) + start;
        w.act(0, |l, now| l.align(at, bar, now));
        let off = (at - w.link(0).beat_zero()).rem_euclid(bar / 2); // at 120 a beat is half a second
        assert!(off.min(bar / 2 - off) <= 2, "{off} us off a bar of {bar}");
        assert!(w.link(0).timeline.beats > before, "a peer takes it");
    }
    let kept = w.link(0).timeline;
    let at = w.link(0).beat_zero() + 2_000_150;
    w.act(0, |l, now| l.align(at, BAR, now));
    assert_eq!(w.link(0).timeline, kept, "a jitter moves nothing");
    w.act(0, |l, now| l.align(now, 0, now));
    w.run(SECOND);
    w.on(1, 90.0);
    w.run(3 * SECOND);
    let kept = w.link(0).timeline;
    w.act(0, |l, now| l.align(now + 777_777, BAR, now));
    assert_eq!((w.link(0).peers(), w.link(0).timeline), (1, kept));
}

/// Anything at all from the network: no panic, and nothing without a bound.
#[test]
fn hostile_messages_are_survived() {
    let here = Ipv4Addr::new(10, 0, 0, 1);
    let mut link = Link::new(120.0, 0, next_id);
    link.set_sync(true);
    link.open(here, SocketAddrV4::new(here, 2000), 0);
    let mut seed = 7u64;
    let mut random = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as i64
    };
    let edges = [0, 1, -1, 1 << 52, -(1 << 52), 5_000_000];
    let mut now = 0;
    for round in 0..50_000u64 {
        now += random() % 300;
        let from = SocketAddrV4::new(Ipv4Addr::new(10, 0, (random() % 8) as u8, (random() % 256) as u8), 2000);
        let mut edge = || edges[(random() % 6) as usize];
        let start_stop = StartStop { playing: true, beats: edge(), time: edge() };
        let timeline = Timeline { bpm: 20.0, beats: edge(), time: edge() };
        let (ghost, host, previous) = (edge(), edge(), edge());
        let id = (random() as u64 % 5000).to_be_bytes();
        let session = if round % 3 == 0 { link.session } else { (random() as u64 % 3000).to_be_bytes() };
        let mut bytes = match round % 4 {
            0 | 1 => wire::state(round % 2 == 0, random() as u8, &id, &State { session, timeline, start_stop, endpoint: from }),
            2 => wire::pong(&wire::ping(host, Some(previous)), &link.measurements.first().map_or(id, |m| m.session), ghost).unwrap(),
            _ => wire::ping(host, None),
        };
        if round % 5 == 0 {
            let at = random() as usize % bytes.len();
            bytes[at] = random() as u8;
        }
        if round % 4 < 2 {
            link.discovered(here, from, &bytes, now);
        } else {
            let from = link.measurements.first().map_or(from, |m| m.to);
            link.pinged(here, from, &bytes, now);
        }
        link.tick(now);
        link.align(now, BAR, now);
        link.set_tempo(random() as f64, now);
        link.beat_zero();
        assert!(link.out.len() <= 2 * MAX_MEASUREMENTS + 4, "{} messages for one", link.out.len());
        assert!(link.out.iter().all(|p| p.bytes.len() < wire::MAX_MESSAGE));
        link.out.clear();
        assert!(link.peers.len() <= MAX_PEERS && link.others.len() <= MAX_SESSIONS + 1 && link.measurements.len() <= MAX_MEASUREMENTS + 1);
        assert!((TEMPO.0..=TEMPO.1).contains(&link.bpm()));
    }
}

#[test]
fn a_peer_cannot_have_another_machine_pinged() {
    let here = Ipv4Addr::new(10, 0, 0, 1);
    let mut link = Link::new(120.0, 0, next_id);
    link.open(here, SocketAddrV4::new(here, 2000), 0);
    let state = |endpoint| State { session: [99; 8], timeline: Timeline { bpm: 90.0, beats: 1, time: 0 }, start_stop: StartStop::default(), endpoint };
    let (from, victim) = (SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 2), 1000), SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 3), 53));
    link.discovered(here, from, &wire::state(false, 5, &[99; 8], &state(victim)), 0);
    assert!(link.out.is_empty() && link.peers.is_empty());
    link.discovered(here, from, &wire::state(false, 5, &[99; 8], &state(SocketAddrV4::new(*from.ip(), 53))), 0);
    assert_eq!(link.out.iter().map(|p| (p.socket, *p.to.ip())).collect::<Vec<_>>(), [(Socket::Ping, *from.ip())]);
}

#[test]
fn pongs_without_times_end_their_measurement() {
    let here = Ipv4Addr::new(10, 0, 0, 1);
    let mut link = Link::new(120.0, 0, next_id);
    link.open(here, SocketAddrV4::new(here, 2000), 0);
    let from = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 2), 1000);
    let state = State { session: [99; 8], timeline: Timeline { bpm: 90.0, beats: 1, time: 0 }, start_stop: StartStop::default(), endpoint: SocketAddrV4::new(*from.ip(), 53) };
    link.discovered(here, from, &wire::state(false, 5, &[99; 8], &state), 0);
    assert_eq!(link.measurements.len(), 1);
    let to = link.measurements[0].to;
    let pong = wire::pong(&wire::ping(0, None), &[99; 8], 0).unwrap();
    for now in 1..=i64::from(PONGS) {
        link.pinged(here, to, &pong, now);
    }
    assert_eq!(link.measurements.len(), 1, "a measurement takes this many pongs");
    link.pinged(here, to, &pong, 1000);
    assert!(link.measurements.is_empty(), "and no more");
}
