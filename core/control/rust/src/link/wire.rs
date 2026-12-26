// SPDX-License-Identifier: AGPL-3.0-or-later
//! Ableton Link's messages (RFC 0012 step 3), as Link's own source lays them out
//! (github.com/Ableton/link, GPL-2.0-or-later: discovery/v1/Messages.hpp, link/v1/Messages.hpp, Payload.hpp and the
//! entries). All numbers are big-endian; times are microseconds, beats millionths of a beat. What comes in is any
//! machine's on the network: a message that is not whole and in range is dropped.

use std::net::{Ipv4Addr, SocketAddrV4};

/// Where every peer sends its state (discovery/IpInterface.hpp).
pub const GROUP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(224, 76, 78, 75), 20808);
/// The longest message, exclusive.
pub const MAX_MESSAGE: usize = 512;
/// Link's tempo range (ClientSessionTimelines.hpp).
pub const TEMPO: (f64, f64) = (20.0, 999.0);
/// The largest time or beat accepted (SafeRange.hpp): sums and conversions of them stay in range.
const FARTHEST: u64 = 1 << 52;

const DISCOVERY: &[u8; 8] = b"_asdp_v\x01";
const LINK: &[u8; 8] = b"_link_v\x01";
const ALIVE: u8 = 1;
const RESPONSE: u8 = 2;
const BYE: u8 = 3;
const PING: u8 = 1;
const PONG: u8 = 2;

/// A peer, or the session it founded.
pub type Id = [u8; 8];

/// A tempo from a beat at a time of the session's shared ("ghost") clock on. Its beat 0 is where every peer's bars start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    pub bpm: f64,
    pub beats: i64,
    pub time: i64,
}

impl Timeline {
    pub fn beat_micros(&self) -> f64 {
        (60e6 / self.bpm).round()
    }
    pub fn beats_at(&self, time: i64) -> i64 {
        self.beats.saturating_add((time.saturating_sub(self.time) as f64 / self.beat_micros() * 1e6).round() as i64)
    }
    pub fn time_at(&self, beats: i64) -> i64 {
        self.time.saturating_add((beats.saturating_sub(self.beats) as f64 / 1e6 * self.beat_micros()).round() as i64)
    }
}

/// Whether the session plays, since which beat, and when that was said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartStop {
    pub playing: bool,
    pub beats: i64,
    pub time: i64,
}

/// What a peer says of itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    pub session: Id,
    pub timeline: Timeline,
    pub start_stop: StartStop,
    /// Where it answers pings.
    pub endpoint: SocketAddrV4,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Discovery {
    /// Its state, good for `ttl` seconds; `alive`: it wants ours back.
    State { alive: bool, ttl: u8, state: State },
    Bye,
}

/// A measurement's times: what the pong carries, 0 where it does not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pong {
    pub session: Id,
    pub ghost: i64,
    pub previous_ghost: i64,
    pub host: i64,
}

fn put(out: &mut Vec<u8>, key: &[u8; 4], value: &[&[u8]]) {
    let size: usize = value.iter().map(|v| v.len()).sum();
    out.extend_from_slice(key);
    out.extend_from_slice(&(size as u32).to_be_bytes());
    value.iter().for_each(|v| out.extend_from_slice(v));
}

fn discovery_header(kind: u8, ttl: u8, from: &Id) -> Vec<u8> {
    let mut out = DISCOVERY.to_vec();
    out.extend_from_slice(&[kind, ttl, 0, 0]); // the group: always 0
    out.extend_from_slice(from);
    out
}

pub fn state(alive: bool, ttl: u8, from: &Id, s: &State) -> Vec<u8> {
    let mut out = discovery_header(if alive { ALIVE } else { RESPONSE }, ttl, from);
    let t = &s.timeline;
    put(&mut out, b"tmln", &[&(t.beat_micros() as i64).to_be_bytes(), &t.beats.to_be_bytes(), &t.time.to_be_bytes()]);
    put(&mut out, b"sess", &[&s.session]);
    put(&mut out, b"stst", &[&[u8::from(s.start_stop.playing)], &s.start_stop.beats.to_be_bytes(), &s.start_stop.time.to_be_bytes()]);
    put(&mut out, b"mep4", &[&s.endpoint.ip().octets(), &s.endpoint.port().to_be_bytes()]);
    out
}

pub fn bye(from: &Id) -> Vec<u8> {
    discovery_header(BYE, 0, from)
}

/// A ping: our clock now, and the peer's as its last pong had it.
pub fn ping(host: i64, previous_ghost: Option<i64>) -> Vec<u8> {
    let mut out = LINK.to_vec();
    out.push(PING);
    put(&mut out, b"__ht", &[&host.to_be_bytes()]);
    if let Some(ghost) = previous_ghost {
        put(&mut out, b"_pgt", &[&ghost.to_be_bytes()]);
    }
    out
}

/// The answer to `ping`, whose own entries go back with it. None: it is no ping.
pub fn pong(ping: &[u8], session: &Id, ghost: i64) -> Option<Vec<u8>> {
    let entries = ping.strip_prefix(LINK)?.strip_prefix(&[PING])?;
    if entries.len() > 32 {
        return None; // more than the two times a ping has (PingResponder.hpp)
    }
    let mut out = LINK.to_vec();
    out.push(PONG);
    put(&mut out, b"sess", &[session]);
    put(&mut out, b"__gt", &[&ghost.to_be_bytes()]);
    out.extend_from_slice(entries);
    Some(out)
}

/// The next number of a value, no larger than any Link peer accepts.
fn number(value: &mut &[u8]) -> Option<i64> {
    let (bytes, rest) = value.split_first_chunk::<8>()?;
    *value = rest;
    Some(i64::from_be_bytes(*bytes)).filter(|n| n.unsigned_abs() <= FARTHEST)
}

/// Each entry's key and value to `take`, which leaves nothing of the value; one it does not know it empties.
fn entries(mut bytes: &[u8], mut take: impl FnMut(&[u8; 4], &mut &[u8]) -> Option<()>) -> Option<()> {
    while !bytes.is_empty() {
        let (key, rest) = bytes.split_first_chunk::<4>()?;
        let (size, rest) = rest.split_first_chunk::<4>()?;
        let (mut value, rest) = rest.split_at_checked(u32::from_be_bytes(*size) as usize)?;
        take(key, &mut value)?;
        if !value.is_empty() {
            return None;
        }
        bytes = rest;
    }
    Some(())
}

/// A discovery message and who sent it. None: it is none, or not whole and in range.
pub fn read_discovery(bytes: &[u8]) -> Option<(Id, Discovery)> {
    if bytes.len() >= MAX_MESSAGE {
        return None;
    }
    let ([kind, ttl, group @ ..], rest) = bytes.strip_prefix(DISCOVERY)?.split_first_chunk::<4>()?;
    let (from, rest) = rest.split_first_chunk::<8>()?;
    if group != &[0, 0] {
        return None;
    }
    let alive = match *kind {
        ALIVE => true,
        RESPONSE => false,
        BYE => return Some((*from, Discovery::Bye)),
        _ => return None,
    };
    let (mut timeline, mut session, mut start_stop, mut endpoint) = (None, None, StartStop::default(), None);
    entries(rest, |key, value| {
        match key {
            b"tmln" => {
                let micros = number(value).filter(|&m| m > 0)?;
                timeline = Some(Timeline { bpm: (60e6 / micros as f64).clamp(TEMPO.0, TEMPO.1), beats: number(value)?, time: number(value)? });
            }
            b"sess" => session = Some(id(value)?),
            b"stst" => {
                let (playing, rest) = value.split_first()?;
                *value = rest;
                start_stop = StartStop { playing: *playing != 0, beats: number(value)?, time: number(value)? };
            }
            b"mep4" => {
                let ([a, b, c, d, high, low], rest) = value.split_first_chunk::<6>()?;
                *value = rest;
                endpoint = Some(SocketAddrV4::new(Ipv4Addr::new(*a, *b, *c, *d), u16::from_be_bytes([*high, *low])));
            }
            _ => *value = &[], // of a newer Link
        }
        Some(())
    })?;
    Some((*from, Discovery::State { alive, ttl: *ttl, state: State { session: session?, timeline: timeline?, start_stop, endpoint: endpoint? } }))
}

fn id(value: &mut &[u8]) -> Option<Id> {
    let (id, rest) = value.split_first_chunk::<8>()?;
    *value = rest;
    Some(*id)
}

/// A pong. None: it is none, or not whole and in range.
pub fn read_pong(bytes: &[u8]) -> Option<Pong> {
    if bytes.len() >= MAX_MESSAGE {
        return None;
    }
    let mut pong = Pong::default();
    entries(bytes.strip_prefix(LINK)?.strip_prefix(&[PONG])?, |key, value| {
        match key {
            b"sess" => pong.session = id(value)?,
            b"__gt" => pong.ghost = number(value)?,
            b"_pgt" => pong.previous_ghost = number(value)?,
            b"__ht" => pong.host = number(value)?,
            _ => *value = &[],
        }
        Some(())
    })?;
    Some(pong)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const ID: Id = [1, 2, 3, 4, 5, 6, 7, 8];
    fn a_state() -> State {
        State {
            session: [9; 8],
            timeline: Timeline { bpm: 120.0, beats: -1_000_000, time: 0x0102 },
            start_stop: StartStop { playing: true, beats: 4_000_000, time: 7 },
            endpoint: SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 2), 0x1234),
        }
    }

    /// The bytes of Link's own layout, written out by hand.
    #[test]
    fn a_state_is_laid_out_as_links() {
        let mut want = b"_asdp_v\x01\x01\x05\x00\x00".to_vec();
        want.extend_from_slice(&ID);
        want.extend_from_slice(b"tmln\x00\x00\x00\x18\x00\x00\x00\x00\x00\x07\xa1\x20\xff\xff\xff\xff\xff\xf0\xbd\xc0\x00\x00\x00\x00\x00\x00\x01\x02");
        want.extend_from_slice(b"sess\x00\x00\x00\x08\x09\x09\x09\x09\x09\x09\x09\x09");
        want.extend_from_slice(b"stst\x00\x00\x00\x11\x01\x00\x00\x00\x00\x00\x3d\x09\x00\x00\x00\x00\x00\x00\x00\x00\x07");
        want.extend_from_slice(b"mep4\x00\x00\x00\x06\x0a\x00\x00\x02\x12\x34");
        assert_eq!(state(true, 5, &ID, &a_state()), want);
        assert_eq!(read_discovery(&want), Some((ID, Discovery::State { alive: true, ttl: 5, state: a_state() })));
        assert_eq!(read_discovery(&bye(&ID)), Some((ID, Discovery::Bye)));
    }

    #[test]
    fn a_ping_comes_back_in_its_pong() {
        let answer = pong(&ping(77, Some(55)), &ID, 99).unwrap();
        assert_eq!(read_pong(&answer), Some(Pong { session: ID, ghost: 99, previous_ghost: 55, host: 77 }));
        assert_eq!(read_pong(&pong(&ping(77, None), &ID, 99).unwrap()).unwrap().previous_ghost, 0);
        assert!(pong(&answer, &ID, 99).is_none(), "a pong is not answered");
        let mut long = ping(77, Some(55));
        long.push(0);
        assert!(pong(&long, &ID, 99).is_none(), "nor a ping with more in it, which would come back larger");
    }

    #[test]
    fn an_entry_not_known_is_skipped() {
        let mut m = state(false, 5, &ID, &a_state());
        put(&mut m, b"aep4", &[&[1, 2, 3]]);
        assert_eq!(read_discovery(&m), Some((ID, Discovery::State { alive: false, ttl: 5, state: a_state() })));
    }

    #[test]
    fn a_message_not_whole_or_in_range_is_dropped() {
        let whole = state(true, 5, &ID, &a_state());
        for n in 0..whole.len() {
            assert_eq!(read_discovery(&whole[..n]), None, "{n} bytes");
        }
        let with = |change: &dyn Fn(&mut State)| {
            let mut s = a_state();
            change(&mut s);
            read_discovery(&state(true, 5, &ID, &s))
        };
        for far in [i64::MIN, i64::MAX, (1 << 52) + 1] {
            assert_eq!(with(&|s| s.timeline.beats = far), None);
            assert_eq!(with(&|s| s.timeline.time = far), None);
            assert_eq!(with(&|s| s.start_stop.beats = far), None);
            assert_eq!(with(&|s| s.start_stop.time = far), None);
        }
        for micros in [0i64, -1, i64::MIN, i64::MAX] {
            let mut m = whole.clone();
            m[28..36].copy_from_slice(&micros.to_be_bytes());
            assert_eq!(read_discovery(&m), None, "{micros} us a beat");
        }
        for (micros, bpm) in [(1i64, 999.0), (1 << 52, 20.0)] {
            let mut m = whole.clone();
            m[28..36].copy_from_slice(&micros.to_be_bytes());
            let read = read_discovery(&m).and_then(|(_, m)| if let Discovery::State { state, .. } = m { Some(state.timeline.bpm) } else { None });
            assert_eq!(read, Some(bpm), "{micros} us a beat");
        }
        for (at, byte) in [(0, b'X'), (7, 2), (8, 0), (8, 9), (10, 1), (11, 1), (24, 0xff)] {
            let mut m = whole.clone();
            m[at] = byte;
            assert_eq!(read_discovery(&m), None, "byte {at}");
        }
        let mut long = whole.clone();
        put(&mut long, b"more", &[&[0; 512]]);
        assert_eq!(read_discovery(&long), None);
    }

    #[test]
    fn a_timeline_goes_both_ways() {
        let t = Timeline { bpm: 133.0, beats: 5_000_000, time: 1_000_000 };
        for beats in [-3_000_000, 0, 5_000_000, 1_234_567_890] {
            assert!((t.beats_at(t.time_at(beats)) - beats).abs() <= 2, "{beats}");
        }
        let far = Timeline { bpm: 20.0, beats: i64::MAX, time: i64::MIN };
        far.beats_at(i64::MAX);
        far.time_at(i64::MIN);
    }
}
