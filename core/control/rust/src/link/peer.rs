// SPDX-License-Identifier: AGPL-3.0-or-later
//! This device as a peer of an Ableton Link session (RFC 0012 step 3), after Link's own source (github.com/Ableton/link,
//! GPL-2.0-or-later: Controller.hpp, Sessions.hpp, Peers.hpp, Measurement.hpp, ClientSessionTimelines.hpp and the
//! discovery gateway): who is there, which session holds, and how its shared clock lies to ours. Messages and the time
//! come in, messages go out in `out`; no socket and no clock is touched here. Times are our clock's microseconds.
//!
//! Each session has a clock of its own ("ghost" time, begun by its founder), measured by pings to one of its peers. Of two
//! sessions that meet the older holds, and within one the timeline of the highest beat: the last change.

use super::wire::{self, Discovery, Id, StartStop, State, Timeline, GROUP, TEMPO};
use std::net::{Ipv4Addr, SocketAddrV4};

const SECOND: i64 = 1_000_000;
const TTL: u8 = 5;
const MAX_TTL: u8 = 10;
/// Our state goes out this often, and on a change, but never closer than the other.
const BROADCAST: i64 = 250_000;
const BROADCAST_GAP: i64 = 50_000;
const MAX_PEERS: usize = 1024; // on each interface
const MAX_SESSIONS: usize = 1024;
const MAX_MEASUREMENTS: usize = 16; // at once: a flood of made-up sessions sets off no flood of ours
/// A measurement: more points than this, from pings each given this long, and given up after so many in a row unanswered.
const POINTS: usize = 100;
const PING_WAIT: i64 = 50_000;
const PINGS: u8 = 5;
/// The most pongs a measurement takes: a real peer's give it its points in about half as many (two each but the first).
const PONGS: u16 = 2 * POINTS as u16;
const REMEASURE: i64 = 30 * SECOND;
/// Sessions this close in age: the lower ID holds.
const SAME_AGE: i64 = 500_000;
/// While no one else is there the session's bars follow ours, when they are off by more than this.
const ALIGNED: i64 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Socket {
    Discovery,
    Ping,
}

/// A message to send from one of the interface's sockets.
#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub interface: Ipv4Addr,
    pub socket: Socket,
    pub to: SocketAddrV4,
    pub bytes: Vec<u8>,
}

struct Interface {
    address: Ipv4Addr,
    pings: SocketAddrV4,
    sent: i64,
    next: i64,
}

struct Peer {
    id: Id,
    interface: Ipv4Addr,
    state: State,
    expires: i64,
}

/// Another session: one being measured, or that does not hold over ours.
struct Other {
    id: Id,
    timeline: Timeline,
}

struct Measurement {
    peer: Id,
    session: Id,
    interface: Ipv4Addr,
    to: SocketAddrV4,
    points: Vec<f64>,
    pings: u8,
    pongs: u16,
    deadline: i64,
}

pub struct Link {
    id: Id,
    session: Id,
    timeline: Timeline,
    /// The session's clock less ours.
    offset: i64,
    start_stop: StartStop,
    sync: bool,
    heard: Option<bool>,
    count: usize,
    interfaces: Vec<Interface>,
    peers: Vec<Peer>,
    others: Vec<Other>,
    measurements: Vec<Measurement>,
    remeasure: i64,
    random: fn() -> Id,
    pub out: Vec<Packet>,
}

impl Link {
    /// Alone in a session of its own at `bpm`.
    pub fn new(bpm: f64, now: i64, random: fn() -> Id) -> Link {
        let id = random();
        Link {
            id,
            session: id,
            timeline: Timeline { bpm: bpm.clamp(TEMPO.0, TEMPO.1), beats: 0, time: 0 },
            offset: -now,
            start_stop: StartStop::default(),
            sync: false,
            heard: None,
            count: 0,
            interfaces: Vec::new(),
            peers: Vec::new(),
            others: Vec::new(),
            measurements: Vec::new(),
            remeasure: i64::MAX,
            random,
            out: Vec::new(),
        }
    }

    pub fn bpm(&self) -> f64 {
        self.timeline.bpm
    }
    /// The peers in our session.
    pub fn peers(&self) -> usize {
        self.count
    }
    /// When the session's beat 0 was, where everyone's bars start.
    pub fn beat_zero(&self) -> i64 {
        self.timeline.time_at(0).saturating_sub(self.offset)
    }
    /// Whether another peer started or stopped the session since the last call, and which.
    pub fn take_heard(&mut self) -> Option<bool> {
        self.heard.take()
    }

    // ---- what is done here ----

    /// The interface at `address`, which answers pings at `pings`, joins.
    pub fn open(&mut self, address: Ipv4Addr, pings: SocketAddrV4, now: i64) {
        self.interfaces.push(Interface { address, pings, sent: i64::MIN / 2, next: now });
    }
    /// An interface leaves, with a goodbye.
    pub fn close(&mut self, address: Ipv4Addr, now: i64) {
        self.out.push(Packet { interface: address, socket: Socket::Discovery, to: GROUP, bytes: wire::bye(&self.id) });
        self.interfaces.retain(|i| i.address != address);
        self.peers.retain(|p| p.interface != address);
        self.measurements.retain(|m| m.interface != address);
        self.recount(now);
    }

    /// The tempo from `now` on, for the whole session; the beat stays where it is.
    pub fn set_tempo(&mut self, bpm: f64, now: i64) {
        let bpm = bpm.clamp(TEMPO.0, TEMPO.1);
        if bpm != self.timeline.bpm {
            self.retime(bpm, self.timeline.beats_at(now + self.offset), now);
        }
    }

    /// The transport was started or stopped here: the session too, with start/stop sync.
    pub fn set_playing(&mut self, playing: bool, now: i64) {
        let time = now + self.offset;
        if self.sync && time > self.start_stop.time {
            self.start_stop = StartStop { playing, beats: self.timeline.beats_at(time), time };
            self.changed();
        }
    }
    pub fn set_sync(&mut self, on: bool) {
        self.sync = on;
        self.heard = None;
    }

    /// A bar of `bar` (millionths of a beat) of our transport starts at `start`: while no one else is there, the session's do.
    pub fn align(&mut self, start: i64, bar: i64, now: i64) {
        if self.count > 0 || bar <= 0 {
            return;
        }
        let into = self.timeline.beats_at(start + self.offset).rem_euclid(bar);
        let off = if into > bar / 2 { into - bar } else { into };
        if (off as f64 / 1e6 * self.timeline.beat_micros()).abs() > ALIGNED as f64 {
            let beats = self.timeline.beats_at(now + self.offset) - off;
            // Later than the beat it had, or no peer would take it: by whole bars, which moves no bar.
            let bars = if beats > self.timeline.beats { 0 } else { (self.timeline.beats - beats) / bar + 1 };
            self.retime(self.timeline.bpm, beats + bars * bar, now);
        }
    }

    /// A new timeline of ours, past the last one's beat so that every peer takes it.
    fn retime(&mut self, bpm: f64, beats: i64, now: i64) {
        let at = Timeline { bpm, beats, time: now + self.offset };
        let beats = beats.max(self.timeline.beats + 1);
        self.timeline = Timeline { bpm, beats, time: at.time_at(beats) };
        self.changed();
    }

    /// Our state changed: it goes out as soon as it may.
    fn changed(&mut self) {
        for i in &mut self.interfaces {
            i.next = i.next.min(i.sent + BROADCAST_GAP);
        }
    }

    // ---- what comes in ----

    /// A message at the interface's discovery socket or the group.
    pub fn discovered(&mut self, interface: Ipv4Addr, from: SocketAddrV4, bytes: &[u8], now: i64) {
        let Some((id, message)) = wire::read_discovery(bytes).filter(|(id, _)| *id != self.id) else { return };
        let Some(pings) = self.interfaces.iter().find(|i| i.address == interface).map(|i| i.pings) else { return };
        match message {
            Discovery::Bye => self.peers.retain(|p| p.id != id || p.interface != interface),
            Discovery::State { alive, ttl, state } => {
                if alive {
                    let bytes = self.state(false, pings);
                    self.out.push(Packet { interface, socket: Socket::Discovery, to: from, bytes });
                }
                // A peer speaks for itself: it cannot have us ping another machine.
                if state.endpoint.ip() == from.ip() {
                    self.saw(id, interface, ttl, state, now);
                }
            }
        }
        self.recount(now);
    }

    fn saw(&mut self, id: Id, interface: Ipv4Addr, ttl: u8, state: State, now: i64) {
        // Known in this session already: what a session did before we joined does not start or stop us.
        let known = self.peers.iter().any(|p| p.state.session == state.session && p.state.start_stop == state.start_stop);
        let expires = now + (i64::from(ttl.min(MAX_TTL)) + 1) * SECOND;
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id && p.interface == interface) {
            (p.state, p.expires) = (state, expires);
        } else if self.peers.iter().filter(|p| p.interface == interface).count() < MAX_PEERS {
            self.peers.push(Peer { id, interface, state, expires });
        } else {
            return;
        }
        if state.session == self.session {
            if state.timeline.beats > self.timeline.beats {
                self.timeline = state.timeline;
                self.changed();
            }
            if !known && state.start_stop.time > self.start_stop.time {
                self.start_stop = state.start_stop;
                if self.sync {
                    self.heard = Some(state.start_stop.playing);
                }
                self.changed(); // passed on whether we follow it or not
            }
        } else if let Some(o) = self.others.iter_mut().find(|o| o.id == state.session) {
            if state.timeline.beats > o.timeline.beats {
                o.timeline = state.timeline;
            }
        } else if self.others.len() < MAX_SESSIONS && self.measurements.len() < MAX_MEASUREMENTS {
            self.others.push(Other { id: state.session, timeline: state.timeline });
            self.measure(state.session, now);
        }
    }

    /// A message at the interface's ping socket: a ping to answer, or the answer to one of ours.
    pub fn pinged(&mut self, interface: Ipv4Addr, from: SocketAddrV4, bytes: &[u8], now: i64) {
        let packet = |bytes| Packet { interface, socket: Socket::Ping, to: from, bytes };
        if let Some(bytes) = wire::pong(bytes, &self.session, now + self.offset) {
            return self.out.push(packet(bytes));
        }
        let Some(pong) = wire::read_pong(bytes) else { return };
        let Some(at) = self.measurements.iter().position(|m| m.interface == interface && m.to == from) else { return };
        let Some(m) = self.measurements.get_mut(at) else { return };
        if pong.session != m.session {
            return self.measured(at, None, now); // it went to another session meanwhile
        }
        m.pongs += 1;
        if m.pongs > PONGS {
            return self.measured(at, None, now); // pongs without times: it holds a measurement's place, never measured
        }
        // The peer's clock less ours, taken half way through a round trip: ours to it and back, then its to us and back.
        if pong.ghost != 0 && pong.host != 0 {
            m.points.push(pong.ghost as f64 - (now as f64 + pong.host as f64) * 0.5);
            if pong.previous_ghost != 0 {
                m.points.push((pong.ghost as f64 + pong.previous_ghost as f64) * 0.5 - pong.host as f64);
            }
        }
        if m.points.len() > POINTS {
            m.points.sort_unstable_by(f64::total_cmp);
            let n = m.points.len();
            let middle = m.points.iter().skip((n - 1) / 2).take(2 - n % 2);
            let offset = (middle.sum::<f64>() / (2 - n % 2) as f64).round() as i64;
            return self.measured(at, Some(offset), now);
        }
        m.deadline = now + PING_WAIT;
        self.out.push(packet(wire::ping(now, Some(pong.ghost))));
    }

    /// Measures a session's clock by one of its peers, its founder where there.
    fn measure(&mut self, session: Id, now: i64) {
        let mut there = self.peers.iter().filter(|p| p.state.session == session);
        let Some(p) = there.clone().find(|p| p.id == session).or_else(|| there.next()) else { return };
        let m = Measurement { peer: p.id, session, interface: p.interface, to: p.state.endpoint, points: Vec::with_capacity(POINTS + 2), pings: 0, pongs: 0, deadline: now + PING_WAIT };
        self.out.push(Packet { interface: m.interface, socket: Socket::Ping, to: m.to, bytes: wire::ping(now, None) });
        self.measurements.retain(|other| other.peer != m.peer);
        self.measurements.push(m);
    }

    /// A measurement ended, with the session's clock less ours, or without.
    fn measured(&mut self, at: usize, offset: Option<i64>, now: i64) {
        let session = self.measurements.swap_remove(at).session;
        if session == self.session {
            if let Some(offset) = offset {
                self.offset = offset;
            } else {
                self.remeasure = now + REMEASURE;
            }
            return;
        }
        let Some(other) = self.others.iter().position(|o| o.id == session) else { return };
        let Some(offset) = offset else {
            self.others.swap_remove(other); // measured as if new when it is seen again
            return;
        };
        let older = offset - self.offset;
        if older > SAME_AGE || (older.abs() < SAME_AGE && session < self.session) {
            let joined = self.others.swap_remove(other);
            self.others.push(Other { id: self.session, timeline: self.timeline });
            (self.session, self.timeline, self.offset) = (joined.id, joined.timeline, offset);
            (self.start_stop, self.heard) = (StartStop::default(), None);
            self.remeasure = now + REMEASURE;
            self.changed();
            self.recount(now);
        }
    }

    /// The peers of our session counted again. The last one gone, we found a session of our own, its beat the old one's.
    fn recount(&mut self, now: i64) {
        let mut ids: Vec<Id> = self.peers.iter().filter(|p| p.state.session == self.session).map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        let before = std::mem::replace(&mut self.count, ids.len());
        if before > 0 && ids.is_empty() {
            let beats = self.timeline.beats_at(now + self.offset);
            self.id = (self.random)();
            self.session = self.id;
            self.offset = -now;
            self.timeline = Timeline { bpm: self.timeline.bpm, beats, time: 0 };
            (self.start_stop, self.heard) = (StartStop::default(), None);
            self.others.clear();
            self.peers.clear();
            self.measurements.clear();
            self.remeasure = i64::MAX;
            self.changed();
        }
    }

    // ---- what time brings ----

    /// What is due by `now`; when the next thing is.
    pub fn tick(&mut self, now: i64) -> i64 {
        let before = self.peers.len();
        self.peers.retain(|p| p.expires > now);
        if self.peers.len() < before {
            let peers = &self.peers;
            self.others.retain(|o| peers.iter().any(|p| p.state.session == o.id));
            self.recount(now);
        }
        let mut at = 0;
        while let Some(m) = self.measurements.get_mut(at) {
            if m.deadline > now {
                at += 1;
            } else if m.pings < PINGS {
                m.pings += 1;
                m.deadline = now + PING_WAIT;
                self.out.push(Packet { interface: m.interface, socket: Socket::Ping, to: m.to, bytes: wire::ping(now, None) });
                at += 1;
            } else {
                self.measured(at, None, now);
            }
        }
        if self.remeasure <= now {
            self.remeasure = now + REMEASURE;
            self.measure(self.session, now);
        }
        for i in 0..self.interfaces.len() {
            let Some((address, pings)) = self.interfaces.get(i).filter(|i| i.next <= now).map(|i| (i.address, i.pings)) else { continue };
            let bytes = self.state(true, pings);
            self.out.push(Packet { interface: address, socket: Socket::Discovery, to: GROUP, bytes });
            if let Some(i) = self.interfaces.get_mut(i) {
                (i.sent, i.next) = (now, now + BROADCAST);
            }
        }
        let due = self.interfaces.iter().map(|i| i.next).chain(self.measurements.iter().map(|m| m.deadline)).chain(self.peers.iter().map(|p| p.expires));
        due.min().unwrap_or(i64::MAX).min(self.remeasure)
    }

    fn state(&self, alive: bool, pings: SocketAddrV4) -> Vec<u8> {
        wire::state(alive, TTL, &self.id, &State { session: self.session, timeline: self.timeline, start_stop: self.start_stop, endpoint: pings })
    }
}

#[cfg(test)]
mod tests;
