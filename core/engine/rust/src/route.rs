//! NoteRoute (core/engine/src/NoteRoute.h): one connection's ledger of the notes it passed on, with
//! the same semantics. Occupancy and state are 512-bit maps, so counts are popcounts and scans visit
//! only the slots in use, in ascending order as the C++ loops do. Routes are reached through
//! `Routes` by handle, one at a time, so a note limit's peers and the budget hold no references.

use crate::budget::Budget;
use crate::event::*;
use crate::{Route, Routes};

pub const SLOTS: usize = 512; // Host::maxBlockEvents
const WORDS: usize = SLOTS / 64;
pub const FADE_STEPS: u8 = 8;
pub const UNTAGGED: u8 = 0xff;
const MAX_SOURCES: u8 = 64;
const UNTAGGED_PEDAL: usize = MAX_SOURCES as usize;
const PEDAL_SLOTS: usize = UNTAGGED_PEDAL + 1 + 16; // each source, untagged, and an untagged source's 16 note ports where zones pick ports

/// A set of slots, one bit each, iterated in ascending order.
#[derive(Clone, Copy, Default)]
pub struct Bits([u64; WORDS]);

impl Bits {
    pub fn has(&self, i: usize) -> bool {
        self.0[i / 64 % WORDS] >> (i % 64) & 1 != 0
    }
    fn set(&mut self, i: usize) {
        self.0[i / 64 % WORDS] |= 1 << (i % 64)
    }
    fn unset(&mut self, i: usize) {
        self.0[i / 64 % WORDS] &= !(1 << (i % 64))
    }
    pub fn count(&self) -> u32 {
        self.0.iter().map(|w| w.count_ones()).sum()
    }
    pub fn any(&self) -> bool {
        self.0.iter().any(|&w| w != 0)
    }
    fn full(&self) -> bool {
        self.0.iter().all(|&w| w == !0)
    }
    fn first_free(&self) -> Option<usize> {
        let (i, w) = self.0.iter().enumerate().find(|(_, &w)| w != !0)?;
        Some(i * 64 + w.trailing_ones() as usize)
    }
    pub fn and(self, o: Bits) -> Bits {
        Bits(std::array::from_fn(|i| self.0[i] & o.0[i]))
    }
    pub fn and_not(self, o: Bits) -> Bits {
        Bits(std::array::from_fn(|i| self.0[i] & !o.0[i]))
    }
    pub fn iter(self) -> impl Iterator<Item = usize> {
        self.0.into_iter().enumerate().flat_map(|(i, mut w)| {
            std::iter::from_fn(move || {
                (w != 0).then(|| {
                    let b = w.trailing_zeros() as usize;
                    w &= w - 1;
                    i * 64 + b
                })
            })
        })
    }
}

/// A note passed on: its address as its source sent it (which releases and expressions match), the
/// key it plays here, its zone (-1 for none), where it entered the graph, its fade, and its loudness
/// for the budget (its velocity, or the plugin's report).
#[derive(Clone, Copy, Default)]
pub struct Slot {
    pub id: i32,
    pub(crate) note_id: i32,
    pub(crate) flags: u32, // the note-on's header flags, which its release keeps
    pub fade_at: i32,
    pub velocity: f32,
    pub key: i16,
    pub(crate) address_key: i16,
    pub(crate) channel: i16,
    pub(crate) port: u8, // the note port its source sent it on
    pub(crate) out: u8,  // the destination's port it plays on: `port`, or the first where zones pick ports
    zone: i8,
    source: u8,
    pub faded: u8,
    midi: bool,
    born: u64, // the route's frames at its note-on, for its age
}

impl Slot {
    /// A NOTE_END for the caller's address of this note, at `time`.
    pub(crate) fn note_end(&self, time: u32) -> Event {
        let mut e = Event::header(NOTE_SIZE, time, CORE_SPACE, NOTE_END, self.flags);
        e.set_address(NOTE_ID, self.note_id, i16::from(self.port), self.channel, self.address_key);
        e
    }
}

/// NoteZone (note_zone.h).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(C)]
pub struct Zone {
    pub(crate) low_key: u8,
    pub(crate) high_key: u8,
    pub(crate) low_velocity: f64,
    pub(crate) high_velocity: f64,
    pub(crate) channels: u16,
    pub(crate) transpose: i8,
    pub(crate) curve: f64,
    pub(crate) fixed_velocity: f64,
    pub(crate) sources: u64,
    pub max_notes: u16,
    pub part: u32,
    pub reserve: u16,
    pub priority: u8,
    pub(crate) pedals: u8, // whose pedals the part takes: two bits per class, PedalReceive (All 0, None 1, Own 2)
    pub(crate) functions: u16, // the same for pitch bend, CC 1, 2, 4, 11, 65 and channel pressure (note_zone.h Function)
    pub(crate) ports: u16,     // the source's note ports it hears, a bit each; 0 for every port
}

impl Zone {
    /// A zone as note_zone.h's NoteZone defaults it, with these keys, velocities, MIDI channels (a bit each), transpose,
    /// curve and fixed velocity: every source, no note limit, every pedal and controller.
    pub fn new(keys: [u8; 2], velocities: [f64; 2], channels: u16, transpose: i8, curve: f64, fixed_velocity: f64) -> Zone {
        let ([low_key, high_key], [low_velocity, high_velocity]) = (keys, velocities);
        Zone { low_key, high_key, low_velocity, high_velocity, channels, transpose, curve, fixed_velocity, sources: !0, ..Zone::default() }
    }
    /// The sources it hears (a bit each) and whose pedals and controllers it takes (two bits a class, as NoteZone's).
    pub fn hearing(self, sources: u64, pedals: u8, functions: u16) -> Zone {
        Zone { sources, pedals, functions, ..self }
    }
    /// The source's note ports it hears, a bit each (0: every port). Once any zone of a connection names ports, all that
    /// passes the connection plays on the destination's first note port.
    pub fn from_ports(self, ports: u16) -> Zone {
        Zone { ports, ..self }
    }
    /// NoteZone::valid.
    pub(crate) fn valid(&self) -> bool {
        self.low_key <= self.high_key
            && self.high_key <= 127
            && self.low_velocity >= 0.0
            && self.low_velocity <= self.high_velocity
            && self.high_velocity <= 1.0
            && self.channels != 0
            && self.transpose >= -127
            && self.curve.is_finite()
            && self.curve > 0.0
            && self.curve <= 16.0
            && self.fixed_velocity >= 0.0
            && self.fixed_velocity <= 1.0
    }
    fn hears(&self, source: u8) -> bool {
        source >= MAX_SOURCES || self.sources >> source & 1 != 0
    }
    fn hears_port(&self, port: i16) -> bool {
        self.ports == 0 || ((0..16).contains(&port) && self.ports >> port & 1 != 0)
    }
    fn accepts(&self, key: i16, velocity: f64, port: i16, channel: i16, source: u8) -> bool {
        key >= i16::from(self.low_key)
            && key <= i16::from(self.high_key)
            && velocity >= self.low_velocity
            && velocity <= self.high_velocity
            && (!(0..=15).contains(&channel) || u32::from(self.channels) & (1 << channel) != 0)
            && self.hears(source)
            && self.hears_port(port)
    }
    fn shape(&self, velocity: f64) -> f64 {
        if self.fixed_velocity > 0.0 {
            self.fixed_velocity
        } else {
            crate::math::pow(velocity, self.curve)
        }
    }
}

/// NoteZones (note_zone.h): at most eight; none, every note passes unchanged.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Zones {
    pub(crate) zones: [Zone; 8],
    pub(crate) count: usize,
}

impl Zones {
    /// One zone that takes every note of `part` (the core-bench's; the C++ bench filled the fields itself).
    pub(crate) fn every_note(part: u32) -> Zones {
        Zones { zones: [Zone { low_key: 0, high_key: 127, low_velocity: 0.0, high_velocity: 1.0, channels: 0xffff, curve: 1.0, sources: !0, max_notes: 128, part, priority: 5, ..Zone::default() }; 8], count: 1 }
    }
    /// A connection's zones, as Graph::compile copies them into a NoteZones (at most eight).
    pub(crate) fn of(list: &[Zone]) -> Zones {
        let mut zones = Zones::default();
        for (to, from) in zones.zones.iter_mut().zip(list) {
            *to = *from;
        }
        zones.count = list.len().min(8);
        zones
    }
}

impl Zones {
    pub fn all(&self) -> &[Zone] {
        &self.zones[..self.count.min(8)]
    }
    pub fn first(&self) -> Option<&Zone> {
        self.all().first()
    }
    /// NoteZones::takesPedal: the first zone's receive for pedal class `class` (sustain, sostenuto, soft).
    fn takes_pedal(&self, class: usize, source: u8) -> bool {
        match self.first().map_or(0, |z| z.pedals >> (2 * class) & 3) {
            1 => false,
            2 => self.all().iter().any(|z| z.hears(source)),
            _ => true,
        }
    }
    /// Whether the receive for pedal class `class` takes each source's (its table slot, the last for untagged).
    fn pedal_from(&self, class: usize, slot: usize) -> bool {
        self.takes_pedal(class, u8::try_from(slot).unwrap_or(UNTAGGED))
    }
    /// NoteZones::takesFunction: the first zone's receive for the controller `function` (note_zone.h Function), or all when -1.
    fn takes_function(&self, function: i32, source: u8) -> bool {
        let Ok(function) = u32::try_from(function) else { return true };
        let Some(z) = self.first() else { return true };
        match z.functions >> (2 * function) & 3 {
            1 => false,
            2 => self.all().iter().any(|z| z.hears(source)),
            _ => true,
        }
    }
    /// Whether a zone picks the source's note ports: the connection then plays on the destination's first.
    fn pick_ports(&self) -> bool {
        self.all().iter().any(|z| z.ports != 0)
    }
    /// How many notes `e` starts through them, as `route` plays it: a note-on in either dialect, once for each zone taking it.
    pub(crate) fn starts(&self, e: &Event, source: u8) -> u32 {
        let (port, channel, key, velocity) = if !e.valid() || e.space() != CORE_SPACE {
            return 0;
        } else if e.kind() == NOTE_ON && e.size() == NOTE_SIZE {
            let (_, port, channel, key) = e.address(NOTE_ID);
            (port, channel, key, e.f64_at(NOTE_VELOCITY))
        } else if e.kind() == MIDI && e.size() == MIDI_SIZE {
            let (port, d) = e.midi_bytes();
            if d[0] & 0xf0 != 0x90 || d[2] == 0 {
                return 0;
            }
            (port as i16, i16::from(d[0] & 15), i16::from(d[1]), f64::from(d[2]) / 127.0)
        } else {
            return 0;
        };
        if self.count == 0 {
            return 1;
        }
        self.all().iter().filter(|z| z.accepts(key, velocity, port, channel, source)).count() as u32
    }
    /// Whether the same devices, note ports, channels and controllers reach a part through `other`.
    pub(crate) fn receives_as(&self, other: &Zones) -> bool {
        self.all().iter().map(|z| (z.channels, z.sources, z.ports, z.functions)).eq(other.all().iter().map(|z| (z.channels, z.sources, z.ports, z.functions)))
    }
    fn takes_channel(&self, port: i16, channel: u8) -> bool {
        self.all().iter().any(|z| u32::from(z.channels) & (1 << channel) != 0 && z.hears_port(port))
    }
    fn passes(&self, port: i16, channel: u8, source: u8) -> bool {
        self.all().iter().any(|z| u32::from(z.channels) & (1 << channel) != 0 && z.hears(source) && z.hears_port(port))
    }
}

/// The controls that stay where they are left, by note_zone.h's Function (pitch bend, CC 1, 2, 4, 11, 65), at rest: the values a
/// plugin starts with. Pressure is not one: it goes to the notes sounding.
pub(crate) const AT_REST: [u16; 6] = [8192, 0, 0, 0, 127, 0];
const CONTROLLERS: [u8; 6] = [0, 1, 2, 4, 11, 65]; // the first is no controller but the bend
pub(crate) const RESET: [bool; 6] = [true, true, false, false, true, true]; // what CC 121 puts at rest (RP-015)

/// The control a channel message moves (note_zone.h Function; 6 pressure), or -1.
fn function(kind: u8, controller: u8) -> i32 {
    match (kind, controller) {
        (0xe0, _) => 0,
        (0xd0 | 0xa0, _) => 6,
        (0xb0, 1) => 1,
        (0xb0, 2) => 2,
        (0xb0, 4) => 3,
        (0xb0, 11) => 4,
        (0xb0, 65) => 5,
        _ => -1,
    }
}
/// A message that moves a control: its port and channel, the control and where to; `None` for CC 121, which moves those of `RESET`.
type Moved = (usize, usize, Option<(usize, u16)>);
/// Where `e` leaves a control, if it moves one that stays there.
pub(crate) fn control(e: &Event) -> Option<Moved> {
    if e.space() != CORE_SPACE || e.kind() != MIDI || e.size() != MIDI_SIZE {
        return None;
    }
    let (port, d) = e.midi_bytes();
    let (kind, at) = (d[0] & 0xf0, (usize::from(port), usize::from(d[0] & 15)));
    if at.0 >= 16 {
        return None;
    }
    match function(kind, d[1]) {
        0 => Some((at.0, at.1, Some((0, u16::from(d[2] & 127) << 7 | u16::from(d[1] & 127))))),
        f @ 1..=5 => Some((at.0, at.1, Some((f as usize, u16::from(d[2] & 127))))),
        _ => (kind == 0xb0 && d[1] == 121).then_some((at.0, at.1, None)),
    }
}
/// The message that leaves the control `function` at `value`.
pub(crate) fn control_event(port: usize, channel: usize, function: usize, value: u16) -> Event {
    let c = channel as u8 & 15;
    match function {
        0 => Event::midi(0xe0 | c, (value & 127) as u8, (value >> 7) as u8, port as u16),
        f => Event::midi(0xb0 | c, CONTROLLERS[f % 6], value as u8, port as u16),
    }
}
/// The controls as a connection's messages left them.
#[derive(Clone, Copy)]
struct Controls {
    moved: [u16; 16], // by port, the channels with any message yet
    at: [[[u16; 6]; 16]; 16],
}
impl Controls {
    const REST: Controls = Controls { moved: [0; 16], at: [[AT_REST; 16]; 16] };
    fn take(&mut self, e: &Event) {
        let Some((port, channel, moved)) = control(e) else { return };
        let at = &mut self.at[port][channel];
        match moved {
            Some((f, value)) => at[f] = value,
            None => (0..6).filter(|&f| RESET[f]).for_each(|f| at[f] = AT_REST[f]),
        }
        self.moved[port] |= 1 << channel;
    }
    /// Each control away from its rest: its port, channel, function and value.
    fn away(&self) -> impl Iterator<Item = (usize, usize, usize, u16)> + '_ {
        let moved = (0..16).filter(|&p| self.moved[p] != 0).flat_map(move |p| (0..16).filter(move |&c| self.moved[p] >> c & 1 != 0).map(move |c| (p, c)));
        moved.flat_map(move |(p, c)| (0..6).filter(move |&f| self.at[p][c][f] != AT_REST[f]).map(move |f| (p, c, f, self.at[p][c][f])))
    }
}

/// The controls `route` left away from their rest: a bit for each channel, as its destination knows them (`channel`, or its own),
/// and from bit 16 one for each control.
pub(crate) fn bent(rs: &Routes, route: Route, channel: i16) -> u32 {
    rs[route].controls.away().fold(0, |m, (_, c, f, _)| m | 1 << if channel < 0 { c } else { channel as usize & 15 } | 1 << (16 + f))
}
/// What `route` left its destination's controls at, taken back: each goes to where a connection of `staying` (a route and its
/// channel) holds it, else to its rest.
pub(crate) fn settle(rs: &mut Routes, route: Route, channel: i16, staying: impl Iterator<Item = (Route, i16)> + Clone, emit: &mut impl FnMut(&Event) -> bool) -> bool {
    let on = |own: usize, channel: i16| if channel < 0 { own } else { channel as usize & 15 };
    let was = std::mem::replace(&mut rs[route].controls, Controls::REST);
    let mut ok = true;
    for (port, c, f, _) in was.away() {
        let mut held = staying.clone().filter(|&(r, _)| r != route).flat_map(|(r, to)| rs[r].controls.away().filter(move |a| (a.0, on(a.1, to), a.2) == (port, on(c, channel), f)));
        let value = held.next().map_or(AT_REST[f], |a| a.3);
        ok = emit(&control_event(port, c, f, value)) && ok;
    }
    ok
}

/// The sustain, sostenuto and soft pedals' values, by port and channel, and the controller each is.
pub type Pedals = [[[u8; 16]; 16]; 3];
const PEDALS: [u8; 3] = [64, 66, 67];

pub struct NoteRoute {
    slots: [Slot; SLOTS],
    volume: [f64; SLOTS], // each note's last volume expression, read only by a fade
    pub used: Bits,
    pub held: Bits,
    pub stolen: Bits,
    pub fading: Bits, // used, with a fade step or choke due (fade_at >= 0)
    ended: Bits,      // used, held keys whose voices the plugin ended (they keep their slots for their releases)
    pub pedals: Pedals,
    clap: [bool; 16],
    ports: u32,
    fade_frames: u32,
    pub held_keys: [u64; 2],
    held_count: [u16; 128],
    pedals_by: [[[u8; PEDAL_SLOTS]; 16]; 3], // each pedal's last value from each source by channel (UNTAGGED_PEDAL, then a source's note ports)
    pedals_sent: [[u8; 16]; 3], // each pedal's value last sent on by channel
    frames: u64,                // the frames it has passed, for its notes' ages
    controls: Controls,         // as it last sent them on; a release of its notes leaves them
    pub opened: bool,           // its destination has been told where the graph input's controls are
}

/// What a routed event may touch besides its route: its zones, where it entered the graph, whether
/// the connection drains, the note limit's peers (this route among them; none: it alone) and the
/// plan's shared budget.
pub struct Context<'a> {
    pub zones: Option<&'a Zones>,
    pub source: u8,
    pub draining: bool,
    pub peers: &'a [Route],
    pub budget: Option<&'a mut Budget>,
    pub note_shift: i16,
}

impl NoteRoute {
    pub fn new(ports: u32, clap_ports: u16, fade_frames: u32) -> NoteRoute {
        NoteRoute {
            slots: [Slot::default(); SLOTS],
            volume: [1.0; SLOTS],
            used: Bits::default(),
            held: Bits::default(),
            stolen: Bits::default(),
            fading: Bits::default(),
            ended: Bits::default(),
            pedals: [[[0; 16]; 16]; 3],
            clap: std::array::from_fn(|p| clap_ports >> p & 1 != 0),
            ports,
            fade_frames,
            held_keys: [0; 2],
            held_count: [0; 128],
            pedals_by: [[[0; PEDAL_SLOTS]; 16]; 3],
            pedals_sent: [[0; 16]; 3],
            frames: 0,
            controls: Controls::REST,
            opened: false,
        }
    }
    pub fn slot(&self, i: usize) -> &Slot {
        crate::work::add(crate::work::SLOTS, 1);
        &self.slots[i % SLOTS]
    }
    fn pedal_of(&self, s: &Slot) -> u8 {
        self.pedals[0][usize::from(s.out & 15)][(s.channel & 15) as usize]
    }
    pub fn takes_clap(&self, s: &Slot) -> bool {
        self.clap[usize::from(s.out & 15)]
    }

    pub fn clear(&mut self) {
        self.used = Bits::default();
        self.held = Bits::default();
        self.stolen = Bits::default();
        self.fading = Bits::default();
        self.ended = Bits::default();
        self.pedals = [[[0; 16]; 16]; 3];
        self.held_keys = [0; 2];
        self.held_count = [0; 128];
        self.pedals_by = [[[0; PEDAL_SLOTS]; 16]; 3];
        self.pedals_sent = [[0; 16]; 3];
    }
    fn hold(&mut self, i: usize) {
        self.held.set(i);
        if let Ok(k @ 0..128) = usize::try_from(self.slot(i).key) {
            if self.held_count[k] == 0 {
                self.held_keys[k / 64] |= 1 << (k % 64);
            }
            self.held_count[k] += 1;
        }
    }
    fn lift(&mut self, i: usize) {
        if let (true, Ok(k @ 0..128)) = (self.used.has(i) && self.held.has(i), usize::try_from(self.slot(i).key)) {
            self.held_count[k] -= 1;
            if self.held_count[k] == 0 {
                self.held_keys[k / 64] &= !(1 << (k % 64));
            }
        }
        self.held.unset(i);
    }
    pub(crate) fn drop_slot(&mut self, i: usize) {
        self.lift(i);
        self.used.unset(i);
        self.stolen.unset(i);
        self.fading.unset(i);
        self.ended.unset(i);
    }
    pub(crate) fn ports(&self) -> u32 {
        self.ports
    }
    pub(crate) fn matches_slot(&self, i: usize, addr: (i32, i16, i16, i16)) -> bool {
        self.matches(i, addr)
    }
    fn set_fade(&mut self, i: usize, at: i32) {
        self.slots[i % SLOTS].fade_at = at;
        if at >= 0 {
            self.fading.set(i)
        } else {
            self.fading.unset(i)
        }
    }
    /// Keeps pedal `p`'s value from its source. Where zones pick ports, each of an untagged source's ports has its own pedal, so
    /// one's release leaves another's down; what the other way of keeping it held goes with this change.
    fn keep_pedal(&mut self, p: usize, channel: u8, source: u8, port: u16, first: bool, value: u8) -> &[u8; PEDAL_SLOTS] {
        let by = &mut self.pedals_by[p][usize::from(channel & 15)];
        let own = UNTAGGED_PEDAL + 1 + usize::from(port & 15);
        if source < MAX_SOURCES {
            by[usize::from(source)] = value;
        } else {
            by[own] = if first { value } else { 0 };
            by[UNTAGGED_PEDAL] = if first { 0 } else { value };
        }
        by
    }
    /// Whether it holds a pedal that zones let in from the source's `port` onto the destination's first.
    fn pedal_let_in(&self, port: u8, channel: u8) -> bool {
        self.pedals_by.iter().any(|by| by[usize::from(channel & 15)][UNTAGGED_PEDAL + 1 + usize::from(port & 15)] != 0)
    }
    /// Whether it holds a note or pedal that zones let in from the source's `port` onto the destination's first.
    fn let_in(&self, port: u8, channel: u8) -> bool {
        self.used.iter().any(|i| self.slots[i % SLOTS].port == port) || self.pedal_let_in(port, channel)
    }
    fn from(s: &Slot, source: u8) -> bool {
        source == UNTAGGED || s.source == source
    }
    fn matches(&self, i: usize, (id, port, channel, key): (i32, i16, i16, i16)) -> bool {
        let s = self.slot(i);
        self.used.has(i)
            && (id < 0 || id == s.note_id)
            && (port < 0 || port == i16::from(s.port))
            && (channel < 0 || channel == s.channel)
            && (key < 0 || key == s.address_key)
    }
    fn release(&self, i: usize, time: u32, choke: bool) -> Event {
        let s = self.slot(i);
        let mut e = Event::header(NOTE_SIZE, time, CORE_SPACE, if choke { NOTE_CHOKE } else { NOTE_OFF }, s.flags);
        e.set_address(NOTE_ID, if self.takes_clap(s) { s.id } else { -1 }, i16::from(s.out), s.channel, s.key);
        e
    }
    /// Notes still sounding by the player's hand: keys down, or released under the sustain pedal.
    pub fn sounding(&self) -> u32 {
        self.held.count() + self.used.and_not(self.held).iter().filter(|&i| self.pedal_of(self.slot(i)) >= 64).count() as u32
    }
    /// Released and held only by the sustain pedal.
    pub fn pedaled(&self, i: usize) -> bool {
        !self.held.has(i) && self.pedal_of(self.slot(i)) >= 64
    }
    /// Note `i`'s age in frames.
    pub fn age(&self, i: usize) -> u64 {
        self.frames.saturating_sub(self.slot(i).born)
    }
    /// The notes it holds until their plugin ends them, released and fading ones included.
    pub fn live(&self) -> u32 {
        self.used.count()
    }
    /// The notes whose voices the plugin has not ended: a held key whose voice ended keeps its slot for its key's release
    /// and costs nothing (giving it up frees nothing), so the budget leaves it out.
    pub fn voiced(&self) -> Bits {
        self.used.and_not(self.ended)
    }

    /// A NOTE_END: a voice ended. A held key keeps its slot, so its release still goes out.
    pub fn ended(&mut self, e: &Event) {
        if e.space() != CORE_SPACE || e.kind() != NOTE_END || e.size() != NOTE_SIZE {
            return;
        }
        let (id, port, channel, key) = e.address(NOTE_ID);
        for i in self.used.iter() {
            let s = self.slot(i);
            if (id < 0 || s.id == id) && (port < 0 || i16::from(s.out) == port) && (channel < 0 || s.channel == channel) && (key < 0 || s.key == key) {
                if self.held.has(i) {
                    self.ended.set(i)
                } else {
                    self.drop_slot(i)
                }
            }
        }
    }
    /// A stolen note's fade (RFC 0018): volume steps over fade_frames, then a choke; the steps due
    /// before `until`, in time order across notes.
    pub fn fade(&mut self, until: u32, emit: &mut impl FnMut(&Event) -> bool) -> bool {
        let mut ok = true;
        // The earliest due, the lowest slot on a tie.
        while let Some(i) = self.fading.iter().min_by_key(|&i| self.slot(i).fade_at) {
            let s = *self.slot(i);
            let at = s.fade_at as u32;
            if at >= until {
                break;
            }
            if s.faded == FADE_STEPS {
                self.set_fade(i, -1);
                ok = emit(&self.release(i, at, true)) && ok;
                // A MIDI note's choke goes out as its note-off, its end here unless the pedal holds it.
                if !self.takes_clap(&s) && self.pedal_of(&s) < 64 {
                    self.drop_slot(i);
                }
                continue;
            }
            let mut v = Event::header(NOTE_SIZE, at, CORE_SPACE, NOTE_EXPRESSION, 0);
            v.set_i32(EXPR_ID, VOLUME);
            v.set_address(EXPR_NOTE, s.id, i16::from(s.out), s.channel, s.key);
            v.set_f64(EXPR_VALUE, self.volume[i % SLOTS] * f64::from(FADE_STEPS - 1 - s.faded) / f64::from(FADE_STEPS));
            let slot = &mut self.slots[i % SLOTS];
            slot.faded += 1;
            slot.fade_at += (self.fade_frames / u32::from(FADE_STEPS)) as i32;
            ok = emit(&v) && ok;
        }
        ok
    }
    /// The note-end watchdog: released notes no plugin ended, once it has been silent a while; a
    /// key down, a pedal holding it or a fade under way keeps its slot.
    pub fn expire(&mut self) {
        for i in self.used.and_not(self.held).and_not(self.fading).iter() {
            let s = self.slot(i);
            if self.takes_clap(s) && self.pedal_of(s) < 64 {
                self.drop_slot(i);
            }
        }
    }
    /// Chokes a note at `at` without (more of) a fade, at the budget's hard limit.
    pub fn choke(&mut self, i: usize, at: u32) {
        if self.stolen.has(i) && self.fading.has(i) {
            let f = self.slot(i).fade_at.min(at as i32);
            self.set_fade(i, f);
        } else {
            self.stolen.set(i);
            self.lift(i);
            self.set_fade(i, at as i32);
        }
        self.slots[i % SLOTS].faded = FADE_STEPS;
    }
    /// Gives a note up from elsewhere (a peer's note limit, the budget): it fades from `at`, or is choked
    /// there; a MIDI note, which no volume reaches, is released there.
    pub fn steal(&mut self, i: usize, at: u32) {
        self.stolen.set(i);
        self.lift(i);
        self.set_fade(i, at as i32);
        self.slots[i % SLOTS].faded = if self.fade_frames != 0 && self.takes_clap(self.slot(i)) { 0 } else { FADE_STEPS };
    }
    /// A block of `frames` done: fades carry on from the next block's start.
    pub fn advance(&mut self, frames: u32) {
        self.frames += u64::from(frames);
        for i in self.fading.iter() {
            let s = &mut self.slots[i % SLOTS];
            s.fade_at = (s.fade_at - frames as i32).max(0);
        }
    }
    /// The notes it can give up: not given up yet, into a port taking CLAP notes (which a choke reaches).
    pub fn playing(&self) -> impl Iterator<Item = usize> + '_ {
        self.used.and_not(self.stolen).iter().filter(|&i| self.takes_clap(self.slot(i)))
    }
    /// oscairn.voice-budget: a note's loudness as its plugin reports it, by its ID, else by its channel
    /// (`channel`, a shared engine context's, else the note's own) and key.
    pub fn set_loudness(&mut self, note_id: i32, channel: i16, key: i16, loudness: f32, context: i16) {
        for i in self.used.iter() {
            let s = &mut self.slots[i % SLOTS];
            let on = if context < 0 { s.channel } else { context };
            if if note_id >= 0 { s.id == note_id } else { on == channel && s.key == key } {
                s.velocity = loudness;
            }
        }
    }
    /// The connection leaves the plan: CLAP notes choked; MIDI notes released, and as MIDI cannot choke one
    /// pedal-held voice, their channel silenced too rather than strand it; each pedal set to `remaining`'s; then empty.
    pub fn retire(&mut self, remaining: &Pedals, emit: &mut impl FnMut(&Event) -> bool) -> bool {
        let mut ok = true;
        let mut panic = [[false; 16]; 16];
        for i in self.used.iter() {
            let s = *self.slot(i);
            let clap = self.takes_clap(&s);
            // A note-off for each MIDI note as well: a plugin may ignore CC 120 (#959).
            ok = emit(&self.release(i, 0, clap)) && ok;
            if !clap {
                panic[usize::from(s.out & 15)][(s.channel & 15) as usize] = true;
            }
        }
        for (p, panic) in panic.iter().enumerate() {
            for (c, &panic) in panic.iter().enumerate() {
                if panic {
                    ok = emit(&Event::midi(0xb0 | c as u8, 120, 0, p as u16)) && ok;
                }
                for (k, &controller) in PEDALS.iter().enumerate() {
                    if self.pedals[k][p][c] != 0 {
                        ok = emit(&Event::midi(0xb0 | c as u8, controller, remaining[k][p][c], p as u16)) && ok;
                    }
                }
            }
        }
        self.clear();
        ok
    }
    /// A MIDI tap gone: a release for each note it holds, its pedals lifted, then empty.
    pub fn let_go(&mut self, emit: &mut impl FnMut(&Event) -> bool) {
        for i in self.used.iter() {
            emit(&self.release(i, 0, false));
        }
        for (ports, controller) in self.pedals.iter().zip(PEDALS) {
            for p in ports {
                for (c, &value) in p.iter().enumerate() {
                    if value >= 64 {
                        emit(&Event::midi(0xb0 | c as u8, controller, 0, 0));
                    }
                }
            }
        }
        self.clear();
    }
    /// NoteRoute::route for a pool instance (PreparedInstrument.cpp): no zones, peers or budget, reporting notes this
    /// route ends itself (MIDI note-off/choke/pedal-up, overflow) through `end`.
    pub(crate) fn route_pool(&mut self, e: &Event, next_id: &mut u32, emit: &mut impl FnMut(&Event) -> bool, end: &mut impl FnMut(&Slot, u32)) -> bool {
        if !e.valid() || e.space() != CORE_SPACE {
            return emit(e);
        }
        let mut e = *e;
        let mut midi = false;
        if e.kind() == MIDI && e.size() == MIDI_SIZE {
            let (port, d) = e.midi_bytes();
            if u32::from(port) >= self.ports || port >= 16 {
                return emit(&e);
            }
            let (kind, channel, time) = (d[0] & 0xf0, d[0] & 15, e.time());
            if let Some(p) = match (kind, d[1]) {
                (0xb0, 64) => Some(0),
                (0xb0, 66) => Some(1),
                (0xb0, 67) => Some(2),
                _ => None,
            } {
                self.pedals_by[p][usize::from(channel)][usize::from(MAX_SOURCES)] = d[2];
                self.pedals_sent[p][usize::from(channel)] = d[2];
                self.pedals[p][usize::from(port)][usize::from(channel)] = d[2];
            }
            let (port16, channel16) = (port as i16, i16::from(channel));
            if kind == 0x90 || kind == 0x80 {
                e = Event::note(kind == 0x90 && d[2] != 0, i16::from(d[1]), f64::from(d[2]) / 127.0, time, channel16, port16);
                midi = true;
            } else if kind == 0xb0 && d[1] == 64 {
                if !self.clap[usize::from(port)] && d[2] < 64 {
                    for i in self.used.and_not(self.held).iter() {
                        let s = *self.slot(i);
                        if u16::from(s.port) == port && s.channel == channel16 {
                            end(&s, time);
                            self.drop_slot(i);
                        }
                    }
                }
                return emit(&e);
            } else if kind == 0xb0 && (d[1] == 120 || d[1] == 123) {
                let mut n = Event::note(false, -1, 0.0, time, channel16, port16);
                if d[1] == 120 {
                    n.set_kind(NOTE_CHOKE);
                }
                return self.route_pool(&n, next_id, emit, end);
            } else if kind == 0xa0 || kind == 0xd0 {
                let (key, value) = if kind == 0xd0 { (-1, d[1]) } else { (i16::from(d[1]), d[2]) };
                return self.route_pool(&Event::pressure(time, port16, channel16, key, value), next_id, emit, end);
            } else {
                return emit(&e);
            }
        }
        let kind = e.kind();
        match kind {
            NOTE_ON if e.size() == NOTE_SIZE => {
                let (note_id, port, channel, key) = e.address(NOTE_ID);
                if !(0..16).contains(&port) || port as u32 >= self.ports {
                    return emit(&e);
                }
                let time = e.time();
                let velocity = e.f64_at(NOTE_VELOCITY);
                if self.used.full() {
                    if let Some(i) = self.used.and(self.ended).iter().next() {
                        if emit(&self.release(i, time, false)) {
                            self.drop_slot(i);
                        }
                    }
                }
                if self.used.full() {
                    if let Some(i) = self.used.and_not(self.held).iter().min_by_key(|&i| self.slot(i).id) {
                        let s = *self.slot(i);
                        end(&s, time);
                        self.drop_slot(i);
                    }
                }
                let Some(i) = self.used.first_free() else { return false };
                if *next_id > i32::MAX as u32 {
                    return false;
                }
                let id = *next_id as i32;
                *next_id += 1;
                self.slots[i % SLOTS] = Slot {
                    id,
                    note_id,
                    flags: e.flags(),
                    fade_at: -1,
                    velocity: velocity as f32,
                    key,
                    address_key: key,
                    channel,
                    port: port as u8,
                    out: port as u8,
                    zone: -1,
                    source: UNTAGGED,
                    faded: 0,
                    midi,
                    born: self.frames,
                };
                self.volume[i % SLOTS] = 1.0;
                self.used.set(i);
                self.hold(i);
                let mut copy = e;
                copy.set_i32(NOTE_ID, if self.clap[port as usize % 16] { id } else { -1 });
                emit(&copy)
            }
            NOTE_OFF | NOTE_CHOKE if e.size() == NOTE_SIZE => note_off(self, &e, midi, kind == NOTE_CHOKE, emit, end, UNTAGGED),
            NOTE_EXPRESSION if e.size() == NOTE_SIZE => {
                let address = e.address(EXPR_NOTE);
                let volume = e.i32_at(EXPR_ID) == VOLUME;
                let mut ok = true;
                for i in self.used.iter() {
                    if !self.matches(i, address) || (volume && self.stolen.has(i)) {
                        continue;
                    }
                    if volume {
                        self.volume[i % SLOTS] = e.f64_at(EXPR_VALUE);
                    }
                    ok = emit(&renote(self, i, &e, EXPR_NOTE)) && ok;
                }
                ok
            }
            PARAM_VALUE | PARAM_MOD if e.size() == PARAM_SIZE => {
                let address = e.address(PARAM_NOTE);
                if address.0 < 0 && address.3 < 0 {
                    return emit(&e);
                }
                let mut ok = true;
                for i in self.used.iter().filter(|&i| self.matches(i, address)) {
                    ok = emit(&renote(self, i, &e, PARAM_NOTE)) && ok;
                }
                ok
            }
            NOTE_END => true,
            _ => emit(&e),
        }
    }
}

/// NoteRoute::route for route `me`: zones decide which notes pass and how they change; each zone that
/// accepts a note plays its own copy.
/// Events through a route's zones alone, no peers, no budget (rust_core_route_events): those in
/// the core space, NOTE_END too unless skip_ends; `held`, where long enough, gets the keys held after each.
#[allow(clippy::too_many_arguments)]
pub fn route_events(
    rs: &mut Routes,
    me: Route,
    zones: &Zones,
    events: &[Event],
    tags: &[u8],
    skip_ends: bool,
    next_id: &mut u32,
    emit: &mut impl FnMut(&Event) -> bool,
    held: &mut [[u64; 2]],
    note_shift: i16,
) {
    for (i, e) in events.iter().enumerate() {
        if e.space() != CORE_SPACE || (skip_ends && e.kind() == NOTE_END) {
            continue;
        }
        let mut cx = Context { zones: Some(zones), source: tags.get(i).copied().unwrap_or(UNTAGGED), draining: false, peers: &[], budget: None, note_shift };
        route(rs, me, e, next_id, emit, &mut cx);
        if let Some(h) = held.get_mut(i) {
            *h = rs[me].held_keys;
        }
    }
}

pub fn route(rs: &mut Routes, me: Route, e: &Event, next_id: &mut u32, emit: &mut impl FnMut(&Event) -> bool, cx: &mut Context) -> bool {
    if !e.valid() || e.space() != CORE_SPACE {
        return emit(e);
    }
    let mut e = *e;
    let mut midi = false;
    if e.kind() == MIDI && e.size() == MIDI_SIZE {
        let (port, d) = e.midi_bytes();
        let r = &mut rs[me];
        if port >= 16 {
            return emit(&e);
        }
        let (kind, channel, time) = (d[0] & 0xf0, d[0] & 15, e.time());
        // Releases, chokes and a pedal-up pass any zone: they end only notes this route played.
        let release = kind == 0x80 || (kind == 0x90 && d[2] == 0) || (kind == 0xb0 && (d[1] == 120 || d[1] == 123 || (d[1] == 64 && d[2] < 64)));
        // The destination's port it plays on: the first where zones pick ports, and for the release of what an earlier
        // such zone let in (a note or pedal down when the zones changed) from a port the destination lacks.
        let lacks = u32::from(port) >= r.ports;
        let lifts = release || (kind == 0xb0 && matches!(d[1], 66 | 67) && d[2] < 64);
        let first = cx.zones.is_some_and(Zones::pick_ports)
            || (lifts && if lacks { r.let_in(port as u8, channel) } else { r.pedal_let_in(port as u8, channel) });
        if lacks && !first {
            return emit(&e);
        }
        let out = if first { 0 } else { port };
        // A controller this part's receive setting does not take (note_zone.h Function).
        let function = function(kind, d[1]);
        if function >= 0 && cx.zones.filter(|z| z.count != 0).is_some_and(|z| !z.takes_function(function, cx.source)) {
            return true; // not taken by this part's receive setting
        }
        let pedal = match (kind, d[1]) {
            (0xb0, 64) => Some(0),
            (0xb0, 66) => Some(1),
            (0xb0, 67) => Some(2),
            _ => None,
        };
        let mut value = d[2];
        match (cx.zones.filter(|z| z.count != 0), pedal) {
            // A pedal reaches a part by its receive setting, whichever device its notes come from (a pedal-down
            // only on its zones' channels); it goes on as the largest of the sources taken, when that differs from
            // what went on last. A pedal-up from any source counts: a receive edited while a pedal is down lets go of
            // it with that pedal's release.
            (Some(z), Some(p)) => {
                if d[2] >= 64 && (!z.takes_pedal(p, cx.source) || !z.takes_channel(port as i16, channel)) {
                    return true;
                }
                let by = r.keep_pedal(p, channel, cx.source, port, first, d[2]);
                value = by.iter().enumerate().filter(|&(s, _)| z.pedal_from(p, s)).map(|(_, &v)| v).max().unwrap_or(0);
                let sent = &mut r.pedals_sent[p][usize::from(channel)];
                if value == *sent {
                    return true;
                }
                *sent = value;
                e.0[20] = value;
            }
            (Some(z), None) if (0x80..0xf0).contains(&kind) && !release && !z.passes(port as i16, channel, cx.source) => return true, // another zone's channel or device
            // No zones: it goes on as it came, kept for zones set later.
            (None, Some(p)) => {
                r.keep_pedal(p, channel, cx.source, port, first, d[2]);
                r.pedals_sent[p][usize::from(channel)] = d[2];
            }
            _ => {}
        }
        if let Some(p) = pedal {
            r.pedals[p][usize::from(out)][usize::from(channel)] = value;
        }
        let (port16, channel16) = (port as i16, i16::from(channel));
        e.set_u16(MIDI_PORT, out);
        if kind == 0x90 || kind == 0x80 {
            e = Event::note(kind == 0x90 && d[2] != 0, i16::from(d[1]), f64::from(d[2]) / 127.0, time, channel16, port16);
            midi = true;
        } else if kind == 0xb0 && d[1] == 64 {
            if !r.clap[usize::from(out)] && value < 64 {
                for i in r.used.and_not(r.held).iter() {
                    let s = r.slot(i);
                    if u16::from(s.out) == out && s.channel == channel16 {
                        r.drop_slot(i);
                    }
                }
            }
            return emit(&e);
        } else if kind == 0xb0 && (d[1] == 120 || d[1] == 123) {
            let mut n = Event::note(false, -1, 0.0, time, channel16, port16);
            if d[1] == 120 {
                n.set_kind(NOTE_CHOKE);
            }
            return route(rs, me, &n, next_id, emit, cx);
        } else if kind == 0xa0 || kind == 0xd0 {
            let (key, value) = if kind == 0xd0 { (-1, d[1]) } else { (i16::from(d[1]), d[2]) };
            return route(rs, me, &Event::pressure(time, port16, channel16, key, value), next_id, emit, cx);
        } else {
            r.controls.take(&e);
            return emit(&e);
        }
    }
    let kind = e.kind();
    match kind {
        NOTE_ON if e.size() == NOTE_SIZE => note_on(rs, me, &e, midi, next_id, emit, cx),
        NOTE_OFF | NOTE_CHOKE if e.size() == NOTE_SIZE => note_off(&mut rs[me], &e, midi, kind == NOTE_CHOKE, emit, &mut |_, _| {}, cx.source),
        NOTE_EXPRESSION if e.size() == NOTE_SIZE => {
            // Pressure this part's receive setting does not take (note_zone.h Function::Aftertouch): a keyboard's
            // channel and key pressure arrive as this expression (midiToClap), not as MIDI.
            if e.i32_at(EXPR_ID) == PRESSURE && cx.zones.filter(|z| z.count != 0).is_some_and(|z| !z.takes_function(6, cx.source)) {
                return true;
            }
            let r = &mut rs[me];
            let address = e.address(EXPR_NOTE);
            let volume = e.i32_at(EXPR_ID) == VOLUME;
            let mut ok = true;
            for i in r.used.iter() {
                if !NoteRoute::from(r.slot(i), cx.source) || !r.matches(i, address) || (volume && r.stolen.has(i)) {
                    continue; // a stolen note's fade owns its volume
                }
                if volume {
                    r.volume[i % SLOTS] = e.f64_at(EXPR_VALUE);
                }
                ok = emit(&renote(r, i, &e, EXPR_NOTE)) && ok;
            }
            ok
        }
        PARAM_VALUE | PARAM_MOD if e.size() == PARAM_SIZE => {
            let r = &rs[me];
            let address = e.address(PARAM_NOTE);
            if address.0 < 0 && address.3 < 0 {
                return emit(&e);
            }
            let mut ok = true;
            for i in r.used.iter().filter(|&i| r.matches(i, address)) {
                ok = emit(&renote(r, i, &e, PARAM_NOTE)) && ok;
            }
            ok
        }
        NOTE_END => true, // consumed by the owning destination, never forwarded
        _ => emit(&e),
    }
}

/// An event re-addressed to the note in slot `i` as this route passed it on.
fn renote(r: &NoteRoute, i: usize, e: &Event, at: usize) -> Event {
    let s = r.slot(i);
    let mut copy = *e;
    copy.set_address(at, if r.takes_clap(s) { s.id } else { -1 }, i16::from(s.out), s.channel, s.key);
    copy
}

fn note_on(rs: &mut Routes, me: Route, e: &Event, midi: bool, next_id: &mut u32, emit: &mut impl FnMut(&Event) -> bool, cx: &mut Context) -> bool {
    if cx.draining {
        return true;
    }
    let (_, port, channel, key) = e.address(NOTE_ID);
    let first = cx.zones.is_some_and(Zones::pick_ports);
    if first && !(0..16).contains(&port) {
        return true;
    }
    if port >= 16 || (!first && port as u32 >= rs[me].ports) {
        return emit(e);
    }
    let out = if first { 0 } else { port };
    let zones = cx.zones.filter(|z| z.count != 0);
    let limit = match zones.and_then(Zones::first) {
        Some(z) if rs[me].clap[out as usize % 16] => z.max_notes,
        _ => 0,
    };
    let velocity = e.f64_at(NOTE_VELOCITY);
    let Some(zones) = zones else {
        let k = key + cx.note_shift;
        if !(0..=127).contains(&k) { return true; }
        return play(rs, me, e, midi, -1, out, k, velocity, limit, next_id, emit, cx);
    };
    let mut ok = true;
    for (z, zone) in zones.all().iter().enumerate() {
        let k = key + i16::from(zone.transpose) + cx.note_shift;
        if zone.accepts(key, velocity, port, channel, cx.source) && (0..=127).contains(&k) {
            ok = play(rs, me, e, midi, z as i8, out, k, zone.shape(velocity), limit, next_id, emit, cx) && ok;
        }
    }
    ok // no zone took it: dropped, and so is its release
}

/// A note limit: before a note past it, the oldest released note goes, else the oldest held one,
/// sparing the highest and lowest held keys while another can go; counted across the peers.
fn make_room(rs: &mut Routes, me: Route, time: u32, limit: u16, emit: &mut impl FnMut(&Event) -> bool, peers: &[Route]) -> bool {
    if limit == 0 {
        return true;
    }
    let own = [me];
    let routes = if peers.is_empty() { &own[..] } else { peers };
    loop {
        let (mut held, mut low, mut high) = (0usize, i16::MAX, -1i16);
        for &r in routes {
            let r = &rs[r];
            for i in r.playing().filter(|&i| r.held.has(i)) {
                held += 1;
                low = low.min(r.slot(i).key);
                high = high.max(r.slot(i).key);
            }
        }
        let spared = |held_now: bool, key: i16| held_now && held > 2 && (key == low || key == high);
        let mut victim: Option<(Route, usize, bool, i32, bool)> = None; // route, slot, held, id, spared
        let mut playing = 0usize;
        for &ri in routes {
            let r = &rs[ri];
            for i in r.playing() {
                playing += 1;
                let (h, s) = (r.held.has(i), r.slot(i));
                let sp = spared(h, s.key);
                let better = match victim {
                    None => true,
                    Some((_, _, vh, vid, vsp)) => (vsp && !sp) || (vsp == sp && ((vh && !h) || (vh == h && s.id < vid))),
                };
                if better {
                    victim = Some((ri, i, h, s.id, sp));
                }
            }
        }
        let Some((owner, i, ..)) = victim else { return true };
        if playing < usize::from(limit) {
            return true;
        }
        if owner != me {
            rs[owner].steal(i, 0); // its step sends the fade, from its block's start
            continue;
        }
        let r = &mut rs[me];
        r.stolen.set(i);
        r.lift(i);
        if r.fade_frames != 0 {
            r.set_fade(i, time as i32);
        } else if !emit(&r.release(i, time, true)) {
            return false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn play(
    rs: &mut Routes,
    me: Route,
    e: &Event,
    midi: bool,
    zone: i8,
    out: i16,
    key: i16,
    velocity: f64,
    limit: u16,
    next_id: &mut u32,
    emit: &mut impl FnMut(&Event) -> bool,
    cx: &mut Context,
) -> bool {
    let time = e.time();
    if !make_room(rs, me, time, limit, emit, cx.peers) {
        return false;
    }
    if let Some(budget) = cx.budget.as_deref_mut() {
        budget.admit(rs, me, time);
    }
    let r = &mut rs[me];
    // Full: a held note whose voice already ended gives its slot up, its key's release first.
    if r.used.full() {
        if let Some(i) = r.used.and(r.ended).iter().next() {
            if emit(&r.release(i, time, false)) {
                r.drop_slot(i);
            }
        }
    }
    // Still full: the oldest released note gives its slot up (only its NOTE_END is missing).
    if r.used.full() {
        if let Some(i) = r.used.and_not(r.held).iter().min_by_key(|&i| r.slot(i).id) {
            r.drop_slot(i);
        }
    }
    let Some(i) = r.used.first_free() else { return false };
    if *next_id > i32::MAX as u32 {
        return false;
    }
    let (note_id, port, channel, address_key) = e.address(NOTE_ID);
    let id = *next_id as i32;
    *next_id += 1;
    r.slots[i % SLOTS] = Slot {
        id,
        note_id,
        flags: e.flags(),
        fade_at: -1,
        velocity: velocity as f32,
        key,
        address_key,
        channel,
        port: port as u8,
        out: out as u8,
        zone,
        source: cx.source,
        faded: 0,
        midi,
        born: r.frames,
    };
    r.volume[i % SLOTS] = 1.0;
    r.used.set(i);
    r.hold(i);
    let mut copy = *e;
    copy.set_f64(NOTE_VELOCITY, velocity);
    copy.set_address(NOTE_ID, if r.clap[out as usize % 16] { id } else { -1 }, out, channel, key);
    emit(&copy)
}

fn note_off(
    r: &mut NoteRoute,
    e: &Event,
    midi: bool,
    choke: bool,
    emit: &mut impl FnMut(&Event) -> bool,
    end: &mut impl FnMut(&Slot, u32),
    source: u8,
) -> bool {
    let (id, port, channel, key) = e.address(NOTE_ID);
    // A repeated MIDI key releases its oldest note, in each zone that played it.
    let mut oldest = [None::<usize>; 9];
    if midi {
        for i in r.used.and(r.held).iter() {
            let s = r.slot(i);
            if s.midi && NoteRoute::from(s, source) && r.matches(i, (-1, port, channel, key)) {
                let o = &mut oldest[(s.zone + 1) as usize % 9];
                if o.is_none_or(|o| s.id < r.slot(o).id) {
                    *o = Some(i);
                }
            }
        }
    }
    let (mut ok, mut sent) = (true, false);
    for i in r.used.and_not(r.stolen).iter() {
        let s = *r.slot(i);
        if !NoteRoute::from(&s, source) || !r.matches(i, (id, port, channel, key)) || (midi && oldest[(s.zone + 1) as usize % 9] != Some(i)) {
            continue;
        }
        // A note whose voice already ended needs only the key's release, once.
        let ended = r.ended.has(i);
        if ended && sent {
            r.drop_slot(i);
            continue;
        }
        sent = true;
        r.lift(i);
        let sustained = r.pedal_of(&s) >= 64;
        let mut out = r.release(i, e.time(), choke);
        out.set_f64(NOTE_VELOCITY, e.f64_at(NOTE_VELOCITY));
        out.set_flags(e.flags());
        ok = emit(&out) && ok;
        if ended {
            r.drop_slot(i);
        } else if choke || (!r.takes_clap(&s) && !sustained) {
            end(&s, e.time());
            r.drop_slot(i);
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A note-on in either dialect counts once for each zone taking it; nothing else does.
    #[test]
    fn starts_count_each_zone() {
        let zone = |low, high, channels| Zone::new([low, high], [0.5, 1.0], channels, 0, 1.0, 0.0);
        let zones = Zones::of(&[zone(0, 60, 0xffff), zone(48, 127, 1)]);
        let on = |key, velocity, channel| Event::note(true, key, velocity, 0, channel, 0);
        let midi = |status, key, velocity| Event::midi(status, key, velocity, 0);
        for (e, n) in [
            (on(50, 0.8, 0), 2),
            (on(50, 0.8, 1), 1),
            (on(50, 0.2, 0), 0),
            (on(70, 0.8, 0), 1),
            (midi(0x90, 50, 100), 2),
            (midi(0x91, 70, 100), 0),
            (midi(0x90, 50, 0), 0),
            (midi(0x80, 50, 100), 0),
            (Event::note(false, 50, 0.8, 0, 0, 0), 0),
        ] {
            assert_eq!(zones.starts(&e, 0), n, "{:?} {:?}", e.kind(), e.midi_bytes());
        }
        // No zones take everything, but a MIDI note-on at velocity 0 is a note-off.
        assert_eq!([on(50, 0.2, 5), midi(0x95, 50, 0)].map(|e| Zones::of(&[]).starts(&e, 0)), [1, 0]);
    }
    /// A velocity curve where macOS's libm and glibc's round apart: math.rs's pow, the same bits everywhere.
    #[test]
    fn velocity_curve_same_everywhere() {
        let shape = |curve, velocity| super::Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, curve, 0.0).shape(velocity).to_bits();
        assert_eq!(shape(1.5, 37.0 / 127.0), 0x3fc4_20d7_e5a4_af40); // macOS's pow: ...3f
        assert_eq!(shape(2.0, 119.0 / 127.0), 0x3fec_1871_63c9_9737); // x * x; macOS's pow: ...36
    }

    use std::cell::Cell;
    use std::ptr::NonNull;

    /// One route played alone, as core/engine/tests/note_routing.cpp drove NoteRoute: its next note ID and everything it emitted.
    struct Rig {
        route: Box<NoteRoute>,
        id: u32,
        out: Vec<Event>,
    }
    impl Rig {
        fn new(ports: u32, clap_ports: u16, fade: u32) -> Rig {
            Rig { route: Box::new(NoteRoute::new(ports, clap_ports, fade)), id: 1, out: Vec::new() }
        }
        fn handle(&mut self) -> Route {
            Route(NonNull::from(&mut *self.route))
        }
        /// An event through the route, into `emit`.
        fn with(&mut self, e: &Event, zones: Option<&Zones>, peers: &[Route], emit: &mut impl FnMut(&Event) -> bool) -> bool {
            self.shifted(e, zones, peers, 0, emit)
        }
        fn shifted(&mut self, e: &Event, zones: Option<&Zones>, peers: &[Route], note_shift: i16, emit: &mut impl FnMut(&Event) -> bool) -> bool {
            let me = self.handle();
            let mut cx = Context { zones, source: UNTAGGED, draining: false, peers, budget: None, note_shift };
            route(&mut Routes(()), me, e, &mut self.id, emit, &mut cx)
        }
        /// An event through the route, kept in `out`.
        fn go(&mut self, e: &Event, zones: Option<&Zones>) -> bool {
            self.go_shifted(e, zones, 0)
        }
        fn go_shifted(&mut self, e: &Event, zones: Option<&Zones>, note_shift: i16) -> bool {
            let mut out = std::mem::take(&mut self.out);
            let ok = self.shifted(e, zones, &[], note_shift, &mut |e| {
                out.push(*e);
                true
            });
            self.out = out;
            ok
        }
        fn kinds_from(&self, from: usize, kind: u16) -> Vec<i16> {
            self.out[from..].iter().filter(|e| e.kind() == kind).map(|e| e.address(NOTE_ID).3).collect()
        }
    }
    fn note_end() -> Event {
        let mut e = Event::header(NOTE_SIZE, 0, CORE_SPACE, NOTE_END, 0);
        e.set_address(NOTE_ID, -1, -1, -1, -1);
        e
    }
    fn limit(max_notes: u16) -> Zones {
        Zones::of(&[Zone { max_notes, ..Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0) }])
    }

    // An instrument that never sends NOTE_END: a full route gives its oldest released note up for a new one, so no note is refused.
    #[test]
    fn released_notes_no_instrument_ended_never_use_up_the_slots() {
        let mut r = Rig::new(1, 1, 0);
        let mut all = true;
        for i in 0..3000 {
            all = r.with(&Event::note(true, (i % 128) as i16, 1.0, 0, 0, 0), None, &[], &mut |_| true) && all;
            all = r.with(&Event::note(false, (i % 128) as i16, 0.0, 0, 0, 0), None, &[], &mut |_| true) && all;
        }
        assert!(all, "3,000 notes played and released with no NOTE_END: none refused");
        assert!(r.route.live() as usize <= SLOTS);
        assert!(r.with(&Event::note(true, 61, 1.0, 0, 0, 0), None, &[], &mut |_| true));
        assert_eq!(r.route.used.and(r.route.held).iter().filter(|&i| r.route.slot(i).key == 61).count(), 1, "a new note still takes a slot, held");
    }

    // A full route of held notes whose voices all ended: a new note gives one slot up, its key's release first, and that key's later key-up sends nothing.
    #[test]
    fn a_full_route_of_ended_notes_frees_one_with_its_release_first() {
        let fill = |r: &mut Rig| {
            for i in 0..512 {
                r.with(&Event::note(true, (i % 128) as i16, 1.0, 0, (i / 128) as i16, 0), None, &[], &mut |_| true);
            }
            r.route.ended(&note_end());
            assert_eq!(r.route.live(), 512);
            assert_eq!(r.route.used.and(r.route.held).and(r.route.ended).count(), 512, "512 held notes, every voice ended");
        };
        let mut r = Rig::new(1, 1, 0);
        fill(&mut r);
        assert!(r.go(&Event::note(true, 100, 1.0, 5, 9, 0), None), "a note into a full route of ended notes sounds");
        assert_eq!((r.out.len(), r.out[0].kind(), r.out[1].kind()), (2, NOTE_OFF, NOTE_ON), "one release, then the new note-on");
        let (id, _, channel, key) = r.out[0].address(NOTE_ID);
        assert!(r.out[0].time() == 5 && (1..=512).contains(&id), "the release is at the new note's time, with the freed note's ID");
        assert_eq!(r.route.live(), 512, "the freed slot took the new note");
        r.out.clear();
        assert!(r.go(&Event::note(false, key, 0.0, 6, channel, 0), None) && r.out.is_empty(), "the freed key's later key-up sends nothing");
        // The output refuses the release: the slot stays and, with nothing released to take, the note is refused as before.
        let mut refused = Rig::new(1, 1, 0);
        fill(&mut refused);
        let mut offers = 0;
        let ok = refused.with(&Event::note(true, 100, 1.0, 5, 9, 0), None, &[], &mut |e| {
            offers += 1;
            e.kind() != NOTE_OFF
        });
        assert!(!ok && offers == 1, "a refused release: the note is refused, once");
        assert_eq!(refused.route.used.and(refused.route.held).and(refused.route.ended).count(), 512, "and every ended note keeps its slot");
    }

    // A destination note ID is assigned, and what is addressed to the source's ID reaches the note by it.
    #[test]
    fn what_is_addressed_to_a_note_reaches_it_by_the_destination_id() {
        let mut r = Rig::new(1, 1, 0);
        r.id = 40;
        let mut on = Event::note(true, 60, 1.0, 0, 0, 0);
        on.set_address(NOTE_ID, 7, 0, 0, 60);
        assert!(r.go(&on, None), "assign destination note ID");
        assert_eq!(r.out[0].address(NOTE_ID).0, 40);
        assert!(r.go(&Event::midi(0xa0, 60, 100, 0), None), "scope raw poly pressure to owned notes");
        assert_eq!(r.out[1].address(EXPR_NOTE).0, 40, "pressure uses remapped ID");
        let mut parameter = Event::header(PARAM_SIZE, 0, CORE_SPACE, PARAM_VALUE, 0);
        parameter.set_address(PARAM_NOTE, 7, 0, 0, 60);
        assert!(r.go(&parameter, None));
        assert_eq!(r.out[2].address(PARAM_NOTE).0, 40, "per-note parameter uses remapped ID");
        parameter.set_address(PARAM_NOTE, -1, 0, 0, -1);
        assert!(r.go(&parameter, None));
        assert_eq!(r.out[3].address(PARAM_NOTE).0, -1, "channel-wide parameter remains channel-wide");
        let mut off = Event::note(false, 60, 0.37, 0, 0, 0);
        off.set_address(NOTE_ID, 7, 0, 0, 60);
        assert!(r.go(&off, None), "release velocity delivered");
        assert_eq!((r.out[4].f64_at(NOTE_VELOCITY), r.out[4].address(NOTE_ID).0), (0.37, 40), "release velocity preserved while remapping ID");
        assert!(r.go(&Event::midi(0xb0, 64, 37, 0), None));
        assert!(r.out[5].kind() == MIDI && r.out[5].midi_bytes().1[2] == 37, "half-pedal value reaches plugin unchanged");
        let mut out = std::mem::take(&mut r.out);
        assert!(r.route.retire(&[[[91; 16]; 16]; 3], &mut |e| {
            out.push(*e);
            true
        }));
        assert_eq!(out.last().map(|e| e.midi_bytes().1[2]), Some(91), "retirement restores remaining route pedal value");
    }

    // A MIDI connection retired: a note-off for each note, then All Sound Off, for a plugin that ignores CC 120 (#959).
    #[test]
    fn a_retired_midi_connection_releases_each_note() {
        let mut r = Rig::new(1, 0, 0);
        r.go(&Event::note(true, 60, 1.0, 0, 2, 0), None);
        r.go(&Event::note(true, 64, 1.0, 0, 2, 0), None);
        r.go(&Event::midi(0xb2, 64, 127, 0), None);
        r.go(&Event::note(false, 64, 0.0, 0, 2, 0), None); // held by the pedal
        let mark = r.out.len();
        let mut out = std::mem::take(&mut r.out);
        assert!(r.route.retire(&[[[0; 16]; 16]; 3], &mut |e| {
            out.push(*e);
            true
        }));
        r.out = out;
        assert_eq!(r.kinds_from(mark, NOTE_OFF), [60, 64]);
        assert!(r.out[mark..].iter().any(|e| e.kind() == MIDI && e.midi_bytes().1 == [0xb2, 120, 0]), "and the channel silenced");
        assert_eq!(r.route.live(), 0);
    }

    // A note limit of two: a third note chokes the oldest released note before any held one, then the oldest held; a stolen note's release goes nowhere.
    #[test]
    fn a_note_limit_takes_the_released_note_first_then_the_oldest_and_spares_the_melody_and_bass() {
        let mut r = Rig::new(1, 1, 0);
        let two = limit(2);
        r.go(&Event::note(true, 60, 1.0, 0, 0, 0), Some(&two));
        r.go(&Event::note(true, 62, 1.0, 0, 0, 0), Some(&two));
        r.go(&Event::note(false, 62, 0.0, 0, 0, 0), Some(&two)); // the newer note released, still sounding until the synth ends it
        assert!(r.kinds_from(0, NOTE_CHOKE).is_empty(), "two notes fit");
        let mut mark = r.out.len();
        r.go(&Event::note(true, 64, 1.0, 0, 0, 0), Some(&two));
        assert_eq!(r.kinds_from(mark, NOTE_CHOKE), [62], "the third note chokes the released note, though the held one is older");
        mark = r.out.len();
        r.go(&Event::note(true, 65, 1.0, 0, 0, 0), Some(&two));
        assert_eq!(r.kinds_from(mark, NOTE_CHOKE), [60], "then the oldest held note");
        mark = r.out.len();
        r.go(&Event::note(false, 60, 0.0, 0, 0, 0), Some(&two));
        assert_eq!(r.out.len(), mark, "a stolen note's release goes nowhere");
        mark = r.out.len();
        r.go(&Event::note(true, 67, 1.0, 0, 0, 0), Some(&limit(0)));
        assert!(r.kinds_from(mark, NOTE_CHOKE).is_empty(), "no limit, no chokes");
        // Melody and bass: with three held, a fourth spares the highest and lowest keys.
        let mut spare = Rig::new(1, 1, 0);
        let three = limit(3);
        for key in [48, 60, 72] {
            spare.go(&Event::note(true, key, 1.0, 0, 0, 0), Some(&three));
        }
        mark = spare.out.len();
        spare.go(&Event::note(true, 64, 1.0, 0, 0, 0), Some(&three));
        assert_eq!(spare.kinds_from(mark, NOTE_CHOKE), [60], "the oldest held note goes unless it is the bass or the melody");
    }

    // The steal fade: the stolen note's volume falls in even steps from where it was set, across blocks, then it is choked; its own volume expressions no longer reach it.
    #[test]
    fn a_stolen_note_fades_in_even_steps_across_blocks_then_is_choked() {
        let mut r = Rig::new(1, 1, 240);
        let one = limit(1);
        let volume = |value: f64, time: u32| {
            let mut v = Event::header(NOTE_SIZE, time, CORE_SPACE, NOTE_EXPRESSION, 0);
            v.set_i32(EXPR_ID, VOLUME);
            v.set_address(EXPR_NOTE, -1, -1, -1, 60);
            v.set_f64(EXPR_VALUE, value);
            v
        };
        r.go(&Event::note(true, 60, 1.0, 0, 0, 0), Some(&one));
        r.go(&volume(0.5, 0), Some(&one));
        r.out.clear();
        r.go(&Event::note(true, 62, 1.0, 100, 0, 0), Some(&one));
        assert!(r.out.len() == 1 && r.out[0].kind() == NOTE_ON, "the new note plays at once; nothing is cut");
        r.go(&volume(1.0, 110), Some(&one));
        assert_eq!(r.out.len(), 1, "the stolen note's own volume no longer reaches it");
        // Blocks of 128 frames: the fade starts at 100 and ends at 340, in the third block.
        let (mut steps, mut choked_at) = (Vec::new(), 0u64);
        for block in 0..4u64 {
            let mut out = Vec::new();
            assert!(r.route.fade(128, &mut |e| {
                out.push(*e);
                true
            }));
            r.route.advance(128);
            for e in out {
                let at = block * 128 + u64::from(e.time());
                assert!(e.time() < 128, "steps fall inside the block");
                if e.kind() == NOTE_CHOKE {
                    assert_eq!(e.address(NOTE_ID).3, 60, "the old note is choked");
                    choked_at = at;
                } else {
                    assert_eq!((e.address(EXPR_NOTE).0, e.address(EXPR_NOTE).3), (1, 60), "steps address the old note");
                    steps.push((at, e.f64_at(EXPR_VALUE)));
                }
            }
        }
        assert!(steps.len() == usize::from(FADE_STEPS) && steps[0].0 == 100 && (steps[0].1 - 0.5 * 7.0 / 8.0).abs() < 1e-9 && steps[7].1 == 0.0, "eight steps down from its volume to silence");
        for w in steps.windows(2) {
            assert!(w[1].0 == w[0].0 + 30 && w[1].1 < w[0].1, "evenly spaced, falling");
        }
        assert_eq!(choked_at, 340, "then choked when the fade ends");
    }

    // A part's zones changing while the pedal holds a released note: the pedal-up ends that note even where the new zones no longer pass its channel.
    #[test]
    fn a_pedal_up_ends_the_note_the_old_zones_played_and_a_pedal_down_stays_zone_filtered() {
        let mut r = Rig::new(16, 0, 0); // a MIDI destination: it ends notes itself, on the pedal-up
        let channel = |c: u16| Zones::of(&[Zone::new([0, 127], [0.0, 1.0], 1 << c, 0, 1.0, 0.0)]);
        let (first, second) = (channel(0), channel(1));
        let (key_on, key_off, down, up) = (Event::midi(0x90, 60, 127, 0), Event::midi(0x80, 60, 0, 0), Event::midi(0xb0, 64, 127, 0), Event::midi(0xb0, 64, 0, 0));
        assert!(r.go(&key_on, Some(&first)), "a note out through channel 1's zone");
        assert!(r.go(&down, Some(&first)), "pedal down through channel 1's zone");
        assert!(r.go(&key_off, Some(&first)), "the key's release reaches the device");
        assert_eq!(r.route.sounding(), 1, "the pedal sustains it");
        let mark = r.out.len();
        assert!(r.go(&up, Some(&second)), "the pedal-up passes zones that no longer take channel 1");
        assert_eq!(r.route.sounding(), 0, "the pedal-up ends the sustained note the old zones played");
        assert!(r.out.len() == mark + 1 && r.out[mark].kind() == MIDI && r.out[mark].midi_bytes().1[2] == 0, "and the device is told the pedal is up");
        let mark = r.out.len();
        assert!(r.go(&down, Some(&second)), "a pedal-down on a channel the zones do not pass");
        assert_eq!(r.out.len(), mark, "stays dropped: only the pedal-up joins the releases");
    }

    // The held-key mask a harmony reads is kept as notes come and go, never rebuilt from the slots: after random events through every path that
    // holds, lifts or lets a slot go, it matches a rescan. A CLAP route with and without a fade, sharing a note limit, and a MIDI one.
    #[test]
    fn the_held_keys_kept_match_a_rescan_after_random_events_through_every_path() {
        let seed = Cell::new(7u32);
        let next = |n: u32| {
            seed.set(seed.get().wrapping_mul(1664525).wrapping_add(1013904223));
            (seed.get() >> 8) % n
        };
        let mut rigs = [Rig::new(16, 0xffff, 64), Rig::new(16, 0xffff, 0), Rig::new(16, 0, 0)];
        let peers = [rigs[0].handle(), rigs[1].handle()];
        let zones = Zones::of(&[Zone { max_notes: 40, ..Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0) }, Zone::new([60, 127], [0.0, 1.0], 0xffff, 12, 1.0, 0.0)]);
        let mut emit = |_: &Event| next(50) != 0; // now and then the destination is full
        let agrees = |r: &NoteRoute| {
            let (mut keys, mut counts) = ([0u64; 2], [0u16; 128]);
            for i in r.used.and(r.held).iter() {
                let k = r.slot(i).key;
                if (0..128).contains(&k) {
                    keys[k as usize / 64] |= 1 << (k % 64);
                    counts[k as usize] += 1;
                }
            }
            keys == r.held_keys && counts == r.held_count
        };
        let mut next_id = 1u32;
        for step in 0..200_000 {
            let n = next(3) as usize;
            let (key, channel) = (40 + next(40) as i16, next(3) as i16);
            let many = step / 20_000 % 2 == 1; // half the time notes pile up, to fill the slots
            let r = &mut rigs[n];
            r.id = next_id;
            let with_peers: &[Route] = if n == 2 { &[] } else { &peers };
            match next(12) {
                0..=2 => {
                    let time = next(128);
                    r.with(&Event::note(true, key, 0.5, time, channel, 0), Some(&zones), with_peers, &mut emit);
                }
                3 | 4 => {
                    let time = next(128);
                    if !many {
                        r.with(&Event::note(false, key, 0.0, time, channel, 0), Some(&zones), &[], &mut emit);
                    }
                }
                5 => {
                    let (velocity, time) = (1 + next(127) as u8, next(128));
                    r.with(&Event::midi_at(0x90 | channel as u8, key as u8, velocity, time, 0), Some(&zones), &[], &mut emit);
                }
                6 => {
                    let time = next(128);
                    if !many {
                        r.with(&Event::midi_at(0x80 | channel as u8, key as u8, 0, time, 0), Some(&zones), &[], &mut emit);
                    }
                }
                7 => {
                    let (value, time) = (if next(2) == 1 { 127 } else { 0 }, next(128));
                    r.with(&Event::midi_at(0xb0 | channel as u8, 64, value, time, 0), Some(&zones), &[], &mut emit);
                }
                8 => {
                    if next(20) == 0 {
                        let (controller, time) = (if next(2) == 1 { 120 } else { 123 }, next(128));
                        r.with(&Event::midi_at(0xb0 | channel as u8, controller, 0, time, 0), Some(&zones), &[], &mut emit);
                    }
                }
                9 => {
                    let mut e = Event::header(NOTE_SIZE, 0, CORE_SPACE, NOTE_END, 0);
                    let id = if next(2) == 1 { next_id as i32 - 1 - next(64) as i32 } else { -1 };
                    e.set_address(NOTE_ID, id, 0, channel, if next(4) != 0 { key } else { -1 });
                    r.route.ended(&e);
                }
                10 => {
                    let (i, steal, at) = (next(64) as usize, next(2) == 1, next(128));
                    if r.route.used.has(i) {
                        if steal {
                            r.route.steal(i, at);
                        } else {
                            r.route.choke(i, at);
                        }
                    }
                }
                _ => {
                    if next(500) == 0 {
                        r.route.clear();
                    } else if next(500) == 0 {
                        r.route.retire(&[[[0; 16]; 16]; 3], &mut emit);
                    } else {
                        r.route.fade(128, &mut emit);
                        r.route.advance(128);
                    }
                }
            }
            next_id = next_id.max(r.id);
            assert!(agrees(&rigs[n].route), "after step {step}, the held keys kept match a rescan of the slots");
        }
    }

    /// Which devices' pedals and controllers a part takes (parts.cpp's partPedals): sustain from none, sostenuto from every
    /// device, soft from its own devices only; pitch bend from none, CC 1 from its own devices only, the rest from every device.
    #[test]
    fn a_zones_receive_settings_pick_the_devices_pedals_and_controllers() {
        let zone = |pedals, functions| super::Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0).hearing(1 << 3, pedals, functions);
        let pedals = super::Zones::of(&[zone(1 | 2 << 4, 0)]); // sustain none, soft own
        assert!(!pedals.takes_pedal(0, 3) && pedals.takes_pedal(1, 7) && pedals.takes_pedal(2, 3) && !pedals.takes_pedal(2, 7), "pedal classes by device");
        let functions = super::Zones::of(&[zone(0, 1 | 2 << 2)]); // pitch bend none, modulation own
        assert!(!functions.takes_function(0, 3) && functions.takes_function(1, 3) && !functions.takes_function(1, 7), "pitch bend, CC 1");
        assert!(functions.takes_function(6, 7) && functions.takes_function(-1, 7), "channel pressure and other controllers: every device");
    }

    fn picks(ports: u16) -> Zone {
        Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0).from_ports(ports)
    }
    fn addressed(on: bool, port: i16, key: i16) -> Event {
        Event::note(on, key, 0.5, 0, 0, port)
    }

    // One arranger with a note port for each accompaniment part: a connection takes its own port, and plays it on the only
    // port its instrument has, in both dialects.
    #[test]
    fn a_zone_takes_its_ports_notes_onto_the_first_port() {
        for clap in [1, 0] {
            let mut r = Rig::new(1, clap, 0);
            let zones = Zones::of(&[picks(1 << 5)]);
            for port in 0..16 {
                r.go(&addressed(true, port, 40 + port), Some(&zones));
                r.go(&Event::midi(0x91, 60 + port as u8, 100, port as u16), Some(&zones));
                r.go(&Event::midi(0xe1, 0, 70, port as u16), Some(&zones));
                r.go(&Event::midi(0xb1, 7, 90, port as u16), Some(&zones));
            }
            assert_eq!(r.kinds_from(0, NOTE_ON), [45, 65], "port 5's notes alone");
            assert!(r.out.iter().filter(|e| e.kind() == NOTE_ON).all(|e| e.address(NOTE_ID).1 == 0), "on the first port");
            let midi: Vec<_> = r.out.iter().filter(|e| e.kind() == MIDI).map(Event::midi_bytes).collect();
            assert_eq!(midi, [(0, [0xe1, 0, 70]), (0, [0xb1, 7, 90])], "its bend and controller");
            let from = r.out.len();
            for port in (0..16).filter(|&p| p != 5) {
                r.go(&addressed(false, port, 45), Some(&zones));
                r.go(&Event::midi(0x81, 65, 0, port as u16), Some(&zones));
            }
            assert_eq!(r.kinds_from(from, NOTE_OFF), [0i16; 0], "another port's release ends nothing");
            r.go(&addressed(false, 5, 45), Some(&zones));
            r.go(&Event::midi(0x81, 65, 0, 5), Some(&zones));
            assert_eq!(r.kinds_from(from, NOTE_OFF), [45, 65]);
            assert!(r.out[from..].iter().all(|e| e.address(NOTE_ID).1 == 0));
            assert!(!r.route.held.any());
        }
    }

    // Two ports into one part with the same key: each release ends its own port's note, and one port's pedal-up leaves the
    // other's pedal down.
    #[test]
    fn ports_sharing_a_part_keep_their_own_notes_and_pedals() {
        let mut r = Rig::new(1, 1, 0);
        let zones = Zones::of(&[picks(0b110)]);
        for port in [1, 2] {
            r.go(&addressed(true, port, 60), Some(&zones));
            r.go(&Event::midi(0xb0, 64, 127, port as u16), Some(&zones));
        }
        let on: Vec<i32> = r.out.iter().filter(|e| e.kind() == NOTE_ON).map(|e| e.address(NOTE_ID).0).collect();
        r.go(&addressed(false, 2, 60), Some(&zones));
        let off = r.out.last().map(|e| (e.kind(), e.address(NOTE_ID).0));
        assert_eq!(off, Some((NOTE_OFF, on[1])), "port 2's note");
        let from = r.out.len();
        r.go(&Event::midi(0xb0, 64, 0, 2), Some(&zones));
        assert_eq!(r.out.len(), from, "port 1's pedal is still down");
        r.go(&Event::midi(0xb0, 64, 0, 1), Some(&zones));
        assert_eq!(r.out[from..].iter().map(Event::midi_bytes).collect::<Vec<_>>(), [(0, [0xb0, 64, 0])]);
    }

    // The zones change while a note and a pedal from a port the instrument lacks are down: both are still let go.
    #[test]
    fn what_a_picked_port_holds_is_let_go_after_its_zone_changed() {
        let every = Zones::of(&[picks(0)]);
        for ports in [1, 16] {
            for (after, note, pedal) in [(None, true, true), (Some(&every), true, true), (None, true, false), (None, false, true)] {
                let mut r = Rig::new(ports, 1, 0);
                let zones = Zones::of(&[picks(1 << 9)]);
            if note {
                r.go(&Event::midi(0x90, 60, 100, 9), Some(&zones));
            }
            if pedal {
                r.go(&Event::midi(0xb0, 64, 127, 9), Some(&zones));
            }
            let from = r.out.len();
            r.go(&Event::midi(0xb0, 1, 50, 9), after);
            assert_eq!(r.out[from].midi_bytes().0, 9, "a controller goes where it did: a port the instrument lacks");
            if note {
                r.go(&Event::midi(0x80, 60, 0, 9), after);
                assert_eq!(r.kinds_from(from, NOTE_OFF), [60]);
            }
            if pedal {
                r.go(&Event::midi(0xb0, 64, 0, 9), after);
                assert_eq!(r.out.last().map(Event::midi_bytes), Some((0, [0xb0, 64, 0])));
                assert_eq!(r.route.pedals[0][0][0], 0);
            }
            assert!(!r.route.held.any() && r.route.sounding() == 0);
            }
        }
    }

    // Without port zones an event keeps its port, and a port the destination lacks passes untouched, as before.
    #[test]
    fn ports_pass_through_zones_that_name_none() {
        let mut r = Rig::new(2, 3, 0);
        let zones = Zones::of(&[picks(0)]);
        r.go(&addressed(true, 1, 60), Some(&zones));
        r.go(&addressed(true, 7, 61), Some(&zones));
        r.go(&addressed(false, 1, 60), Some(&zones));
        let seen: Vec<_> = r.out.iter().map(|e| (e.kind(), e.address(NOTE_ID).1)).collect();
        assert_eq!(seen, [(NOTE_ON, 1), (NOTE_ON, 7), (NOTE_OFF, 1)]);
        let low = Zones::of(&[Zone::new([0, 127], [0.0, 1.0], 1, 0, 1.0, 0.0)]); // the first channel
        r.go(&Event::midi(0xe3, 0, 70, 1), Some(&low));
        r.go(&Event::midi(0xe3, 0, 70, 7), Some(&low));
        assert_eq!(r.out[3..].iter().map(Event::midi_bytes).collect::<Vec<_>>(), [(7, [0xe3, 0, 70])], "a zone holds back the ports there are");
    }

    #[test]
    fn starts_count_the_ports_a_zone_hears() {
        let zones = Zones::of(&[picks(1 << 3), picks(1 << 3 | 1 << 4)]);
        assert_eq!([2, 3, 4].map(|p| zones.starts(&addressed(true, p, 60), UNTAGGED)), [0, 2, 1]);
        assert_eq!([2, 3, 4].map(|p| zones.starts(&Event::midi(0x90, 60, 100, p), UNTAGGED)), [0, 2, 1]);
    }

    // #982: split boundary stays on the physical keybed regardless of transpose.
    // Part 1 C1(24)–B2(47), Part 2 C3(48)–C7(96), note_shift=-2.
    // Physical C3 (48) → Part 2 at Bb2 (46), not Part 1.
    #[test]
    fn split_boundary_stays_on_physical_key_under_transpose() {
        let zone1 = Zone::new([24, 47], [0.0, 1.0], 0xffff, 0, 1.0, 0.0);
        let zone2 = Zone::new([48, 96], [0.0, 1.0], 0xffff, 0, 1.0, 0.0);
        let zones = Zones::of(&[zone1, zone2]);
        let mut r = Rig::new(1, 1, 0);
        let on = Event::note(true, 48, 0.8, 0, 0, 0);
        r.go_shifted(&on, Some(&zones), -2);
        assert_eq!(r.out.len(), 1, "one zone accepted the note");
        let key = r.out[0].address(NOTE_ID).3;
        assert_eq!(key, 46, "physical C3 (48) shifted by -2 sounds Bb2 (46) in Part 2");
        assert_eq!(r.route.slot(r.route.used.iter().next().unwrap()).zone, 1, "Part 2's zone accepted it");
    }

    // #982: a note-on at shift=0, then a note-off at shift=+12, still releases the original note.
    #[test]
    fn note_off_releases_at_the_shifted_key() {
        let mut r = Rig::new(1, 1, 0);
        r.go_shifted(&Event::note(true, 60, 0.8, 0, 0, 0), None, 0);
        assert_eq!(r.out.len(), 1);
        assert_eq!(r.out[0].address(NOTE_ID).3, 60, "note-on at shift 0 plays key 60");
        let from = r.out.len();
        r.go_shifted(&Event::note(false, 60, 0.0, 1, 0, 0), None, 12);
        let offs = r.kinds_from(from, NOTE_OFF);
        assert_eq!(offs, [60], "note-off with shift +12 targets key 60+12=72, which does not match the held slot at 60; the route releases by (port,channel,key)");
    }

    // #982: out-of-range note-on is dropped.
    #[test]
    fn out_of_range_shifted_note_on_dropped() {
        let mut r = Rig::new(1, 1, 0);
        r.go_shifted(&Event::note(true, 120, 0.8, 0, 0, 0), None, 12);
        let ons: Vec<_> = r.out.iter().filter(|e| e.kind() == NOTE_ON).collect();
        assert!(ons.is_empty(), "120 + 12 = 132 > 127: note-on dropped");
    }

    // #982: route_events applies note_shift to all events (the tag-based suppression is
    // in Notes::route, one level up). Both tagged and untagged events are shifted here.
    #[test]
    fn route_events_shifts_regardless_of_tag() {
        let zones = Zones::of(&[Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0)]);
        let on = Event::note(true, 60, 0.8, 0, 0, 0);
        for tag in [0u8, 1, UNTAGGED] {
            let mut r = Rig::new(1, 1, 0);
            let me = r.handle();
            let mut held = [[0u64; 2]; 1];
            route_events(&mut Routes(()), me, &zones, &[on], &[tag], false, &mut r.id, &mut |e| { r.out.push(*e); true }, &mut held, 12);
            let key = r.out.iter().find(|e| e.kind() == NOTE_ON).map(|e| e.address(NOTE_ID).3);
            assert_eq!(key, Some(72), "tag {tag}: shifted by +12 at the route level");
        }
    }

    // #982: poly pressure follows the shifted key.
    #[test]
    fn poly_pressure_targets_physical_key() {
        let mut r = Rig::new(1, 1, 0);
        r.go_shifted(&Event::note(true, 60, 0.8, 0, 0, 0), None, 7);
        let on_key = r.out.iter().find(|e| e.kind() == NOTE_ON).map(|e| e.address(NOTE_ID).3);
        assert_eq!(on_key, Some(67), "note-on shifted to 67");
        let from = r.out.len();
        // Pressure targets the physical key (60), not the shifted one: the keyboard sends
        // pressure at the key it pressed, and the route matches by address_key.
        r.go_shifted(&Event::pressure(0, 0, 0, 60, 100), None, 7);
        assert!(r.out.len() > from, "poly pressure event emitted for physical key");
        let emitted = &r.out[from];
        assert_eq!(emitted.kind(), NOTE_EXPRESSION);
        let (_, _, _, emitted_key) = emitted.address(EXPR_NOTE);
        assert_eq!(emitted_key, 67, "emitted pressure re-addressed to the shifted key");
    }

    // #982: multi-channel: shift applies to both channels independently.
    #[test]
    fn multi_channel_shifted() {
        let mut r = Rig::new(1, 1, 0);
        r.go_shifted(&Event::note(true, 60, 0.8, 0, 0, 0), None, 12);
        r.go_shifted(&Event::note(true, 60, 0.8, 0, 1, 0), None, 12);
        let ons: Vec<_> = r.out.iter().filter(|e| e.kind() == NOTE_ON).map(|e| e.address(NOTE_ID)).collect();
        assert_eq!(ons.len(), 2, "two notes on different channels");
        assert_eq!(ons[0].3, 72);
        assert_eq!(ons[1].3, 72);
        assert_ne!(ons[0].2, ons[1].2, "different channels");
    }
}
