// SPDX-License-Identifier: AGPL-3.0-or-later
//! Ableton Link (RFC 0012 step 3): tempo, beat and bar shared with every Link app and device on the network, and start and
//! stop where chosen. `peer.rs` is the protocol; here are its sockets, on a thread of their own, and what passes between it
//! and the audio thread, which is atomics alone: a flood costs that thread's time, never a block's.
//!
//! Nothing is open until an interface is chosen, and only those chosen are (RFC 0039). IPv4 only: Link's own apps fall back
//! to IPv6 where a network carries no IPv4 multicast.

mod peer;
mod wire;

use crate::sys;
use oscairn_engine_core::process::steady_ns;
use oscairn_engine_core::transport::{LinkTime, Transport};
use oscairn_hardware_timeline::ClockMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{fence, AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The bar everyone's downbeats meet on, in millionths of a beat: the transport's, which is 4/4 wherever Link is followed.
const BAR: i64 = 4_000_000;
/// Interfaces come and go: looked for this often (Link's own period).
const SCAN: i64 = 5_000_000;
/// The longest wait for a message, so that what the control thread asks and what the audio thread says is seen.
const WAIT_MS: i64 = 50;
/// Messages read from one socket before the others and the timers have their turn.
const AT_ONCE: usize = 32;

fn micros() -> i64 {
    steady_ns() / 1000
}

fn random() -> wire::Id {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(steady_ns()).to_be_bytes() // seeded by the system
}

/// What the session is now: beat 0 at `zero` (our clock's microseconds) and on from there at `bpm`. No bpm: Link is off.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Reading {
    bpm: f64,
    zero: i64,
    peers: u32,
}

/// Between Link's thread and the audio thread: the session's reading, a seqlock whose writers hold the `Net`'s lock, and
/// back when a bar of the transport's starts.
#[derive(Default)]
pub struct Clock {
    seq: AtomicU32,
    bpm: AtomicU64,
    zero: AtomicI64,
    peers: AtomicU32,
    /// Our clock's microseconds; 0: the transport does not play.
    bar: AtomicI64,
}

impl Clock {
    fn write(&self, r: Reading) {
        let seq = self.seq.load(Relaxed);
        self.seq.store(seq.wrapping_add(1), Relaxed);
        fence(Release);
        self.bpm.store(r.bpm.to_bits(), Relaxed);
        self.zero.store(r.zero, Relaxed);
        self.peers.store(r.peers, Relaxed);
        self.seq.store(seq.wrapping_add(2), Release);
    }
    /// None while it is being written.
    fn read(&self) -> Option<Reading> {
        let seq = self.seq.load(Acquire);
        let r = Reading { bpm: f64::from_bits(self.bpm.load(Relaxed)), zero: self.zero.load(Relaxed), peers: self.peers.load(Relaxed) };
        fence(Acquire);
        (seq & 1 == 0 && seq == self.seq.load(Relaxed)).then_some(r)
    }
}

/// A callback this far from its time (nanoseconds) is not counted, unless more than so many in a row are.
const LATE: f64 = 1e6;
const MOST_LATE: u32 = 16;

/// The audio thread's side: where the session is at each block. Allocates nothing, takes no lock.
pub struct Follower {
    clock: Arc<Clock>,
    last: Reading,
    /// When each block is heard, smoothed: the callback comes a little early or late.
    map: ClockMap,
    rate: f64,
    sample: u64,
    /// Callbacks in a row that came `LATE`.
    late: u32,
}

impl Follower {
    pub fn new(clock: Arc<Clock>) -> Follower {
        Follower { clock, last: Reading::default(), map: ClockMap::new(1.0, 1.0), rate: 0.0, sample: 0, late: 0 }
    }

    /// The transport at a block of `frames` heard at `at` (steady nanoseconds; 0: not known, and Link is not followed).
    /// `follow`: the transport keeps its own time, no MIDI clock's.
    pub fn block(&mut self, transport: &mut Transport, follow: bool, at: i64, frames: u32) {
        self.last = self.clock.read().unwrap_or(self.last);
        if !follow || at == 0 || self.last.bpm == 0.0 {
            self.rate = 0.0;
            self.clock.bar.store(0, Relaxed);
            return transport.follow_link(None, frames);
        }
        let rate = transport.sample_rate();
        // A callback the system held up says nothing of the device's clock; one after another do: blocks were lost.
        let late = self.map.valid() && (at as f64 - self.map.ticks(self.sample as f64) as f64).abs() > LATE;
        self.late = if late { self.late + 1 } else { 0 };
        if rate != self.rate || self.late > MOST_LATE {
            (self.rate, self.map, self.sample, self.late) = (rate, ClockMap::new(1e9 / rate, rate), 0, 0);
        }
        if self.late == 0 {
            self.map.observe(self.sample, at);
        }
        let heard = self.map.ticks(self.sample as f64);
        self.sample += u64::from(frames);
        let Reading { bpm, zero, peers } = self.last;
        let beats = heard.saturating_sub(zero.saturating_mul(1000)) as f64 / 60e9 * bpm;
        transport.follow_link(Some(LinkTime { tempo: bpm, beats, peers: peers > 0 }), frames);
        // A bar of ours, for the session to follow while no one else is there.
        let now = transport.current();
        let into = (now.song_pos_beats - now.bar_start) as f64 / clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR as f64;
        self.clock.bar.store(if transport.playing() { (heard - (into * 60e9 / bpm) as i64) / 1000 } else { 0 }, Relaxed);
    }
}

/// An interface's sockets.
struct Open {
    name: String,
    address: Ipv4Addr,
    /// Hears what is sent to every peer.
    group: Arc<UdpSocket>,
    /// Sends our state, and hears the answers.
    discovery: Arc<UdpSocket>,
    pings: Arc<UdpSocket>,
    /// It could not send: opened anew at the next look, if it is still there.
    failed: bool,
}

impl Open {
    fn new(name: String, address: Ipv4Addr) -> std::io::Result<(Open, SocketAddrV4)> {
        let own = || -> std::io::Result<UdpSocket> {
            let socket = UdpSocket::bind((address, 0))?;
            sys::multicast_from(&socket, address)?;
            Ok(socket)
        };
        let (group, discovery, pings) = (sys::shared_udp(wire::GROUP.port())?, own()?, own()?);
        group.join_multicast_v4(wire::GROUP.ip(), &address)?;
        for socket in [&group, &discovery, &pings] {
            socket.set_multicast_loop_v4(address.is_loopback())?; // this computer's own apps meet on its loopback alone
            socket.set_nonblocking(true)?;
        }
        let SocketAddr::V4(at) = pings.local_addr()? else { return Err(std::io::ErrorKind::Unsupported.into()) };
        Ok((Open { name, address, group: Arc::new(group), discovery: Arc::new(discovery), pings: Arc::new(pings), failed: false }, at))
    }
}

struct Net {
    link: peer::Link,
    open: Vec<Open>,
    chosen: Vec<String>,
    scan: i64,
    clock: Arc<Clock>,
    written: Reading,
}

impl Net {
    /// What is due, sent, and told to the audio thread; when it is next.
    fn step(&mut self) -> i64 {
        let now = micros();
        if self.scan <= now {
            self.scan = now + SCAN;
            self.look(now);
        }
        let bar = self.clock.bar.load(Relaxed);
        if bar != 0 {
            self.link.align(bar, BAR, now);
        }
        let due = self.link.tick(now).min(self.scan);
        self.send();
        let r = Reading { bpm: self.link.bpm(), zero: self.link.beat_zero(), peers: self.link.peers() as u32 };
        if r != self.written {
            self.clock.write(r);
            self.written = r;
        }
        due - now
    }

    /// The interfaces chosen that are there opened, the others closed.
    fn look(&mut self, now: i64) {
        let Ok(mut there) = sys::interfaces() else { return };
        there.retain(|(name, _)| self.chosen.contains(name));
        for o in std::mem::take(&mut self.open) {
            if !o.failed && there.iter().any(|(name, address)| *name == o.name && *address == o.address) {
                self.open.push(o);
            } else {
                self.link.close(o.address, now);
                self.send_from(&o);
            }
        }
        for (name, address) in there {
            if self.open.iter().any(|o| o.address == address) {
                continue;
            }
            // One that cannot be opened now is tried again at the next look.
            if let Ok((o, pings)) = Open::new(name, address) {
                self.link.open(address, pings, now);
                self.open.push(o);
            }
        }
    }

    fn send(&mut self) {
        for p in std::mem::take(&mut self.link.out) {
            let Some(o) = self.open.iter_mut().find(|o| o.address == p.interface) else { continue };
            let socket = if p.socket == peer::Socket::Ping { &o.pings } else { &o.discovery };
            if socket.send_to(&p.bytes, p.to).is_err_and(|e| p.to == wire::GROUP && e.kind() != std::io::ErrorKind::WouldBlock) {
                o.failed = true;
            }
        }
    }
    /// An interface's last messages.
    fn send_from(&mut self, o: &Open) {
        self.link.out.retain(|p| {
            let its = p.interface == o.address;
            if its {
                let _ = o.discovery.send_to(&p.bytes, p.to);
            }
            !its
        });
    }

    fn sockets(&self) -> Vec<(Ipv4Addr, bool, Arc<UdpSocket>)> {
        self.open.iter().flat_map(|o| [(o.address, false, o.group.clone()), (o.address, false, o.discovery.clone()), (o.address, true, o.pings.clone())]).collect()
    }
}

/// Link on, until it is dropped, with a goodbye.
pub struct Link {
    net: Arc<Mutex<Net>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn lock(net: &Mutex<Net>) -> MutexGuard<'_, Net> {
    net.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Link {
    /// Joins what is on the interfaces named, or founds a session at `bpm`. `clock` is for one Link at a time.
    pub fn new(clock: Arc<Clock>, bpm: f64, interfaces: Vec<String>, sync: bool) -> std::io::Result<Link> {
        let mut link = peer::Link::new(bpm, micros(), random);
        link.set_sync(sync);
        let net = Arc::new(Mutex::new(Net { link, open: Vec::new(), chosen: interfaces, scan: 0, clock, written: Reading::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        let (theirs, stopped) = (net.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("oscairn-link".into()).spawn(move || run(&theirs, &stopped))?;
        Ok(Link { net, stop, thread: Some(thread) })
    }

    pub fn set_interfaces(&self, names: Vec<String>) {
        let mut net = lock(&self.net);
        (net.chosen, net.scan) = (names, 0);
    }
    pub fn set_sync(&self, on: bool) {
        lock(&self.net).link.set_sync(on);
    }
    /// The session's tempo from now on, in Link's range.
    pub fn set_tempo(&self, bpm: f64) {
        let mut net = lock(&self.net);
        net.link.set_tempo(bpm, micros());
        net.step();
    }
    /// The tempo of what was opened here: the session's, unless others are in it. Whether it is.
    pub fn found(&self, bpm: f64) -> bool {
        let mut net = lock(&self.net);
        let alone = net.link.peers() == 0;
        if alone {
            net.link.set_tempo(bpm, micros());
            net.step();
        }
        alone
    }
    pub fn set_playing(&self, playing: bool) {
        let mut net = lock(&self.net);
        net.link.set_playing(playing, micros());
        net.step();
    }
    pub fn tempo(&self) -> f64 {
        lock(&self.net).link.bpm()
    }
    pub fn peers(&self) -> usize {
        lock(&self.net).link.peers()
    }
    /// Whether another peer started or stopped the session since the last call, and which.
    pub fn take_heard(&self) -> Option<bool> {
        lock(&self.net).link.take_heard()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let mut net = lock(&self.net);
        net.clock.write(Reading::default());
        net.chosen.clear();
        net.look(micros());
    }
}

fn run(net: &Mutex<Net>, stop: &AtomicBool) {
    let mut bytes = [0u8; wire::MAX_MESSAGE];
    while !stop.load(Acquire) {
        let (due, sockets) = {
            let mut net = lock(net);
            (net.step(), net.sockets())
        };
        let mut fds: Vec<sys::PollFd> = sockets.iter().map(|(_, _, s)| sys::PollFd::new(sys::raw(&**s), sys::POLLIN)).collect();
        let wait = (due / 1000 + 1).clamp(1, WAIT_MS) as i32;
        if sys::poll(&mut fds, wait).is_err() {
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }
        for ((interface, pings, socket), _) in sockets.iter().zip(&fds).filter(|(_, fd)| fd.revents != 0) {
            for _ in 0..AT_ONCE {
                // One longer than any of Link's is cut to a length that is refused.
                let Ok((size, SocketAddr::V4(from))) = socket.recv_from(&mut bytes) else { break };
                let (now, message) = (micros(), bytes.get(..size).unwrap_or_default());
                let mut net = lock(net);
                if *pings {
                    net.link.pinged(*interface, from, message, now);
                } else {
                    net.link.discovered(*interface, from, message, now);
                }
                net.send();
            }
        }
    }
}

/// The interfaces there are with an IPv4 address: each one's name and address.
pub fn interfaces() -> Vec<(String, Ipv4Addr)> {
    sys::interfaces().unwrap_or_default()
}

#[cfg(test)]
mod tests;
