// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn.ui-channel (RFC 0048 step 4, ui-channel.h): the room a plugin's channels get at init, written from process()
//! without a wait, a lock or an allocation, and read on the host's own thread at no more than each channel's rate.
//!
//! A channel's messages live in slots of atomic words, so the writer and a reader never race on plain memory. A `latest`
//! channel is a triple buffer: the writer fills its own slot and swaps it with the published one, the reader swaps the
//! published one for its own, so neither waits or retries and no message is torn. A `queue` has
//! OSCAIRN_UI_CHANNEL_QUEUE_LENGTH slots in a ring. Each has one writer (the audio thread) and one reader (under `reader`).
use oscairn_clap_sys::oscairn_ui_channel_direction::*;
use oscairn_clap_sys::oscairn_ui_channel_kind::*;
use oscairn_clap_sys::oscairn_ui_channel_type::*;
use crate::host::{main, Host};
use oscairn_clap_sys::*;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A channel counts as open this long after a UI last read it.
const OPEN_FOR: Duration = Duration::from_secs(1);
const QUEUE: u32 = OSCAIRN_UI_CHANNEL_QUEUE_LENGTH;

const NEW: u32 = 4; // latest: the published slot was written since the reader last took it
const LATEST: u32 = 3; // slots of a latest channel

struct Slot {
    len: AtomicU32,
    words: Box<[AtomicU32]>,
}
impl Slot {
    fn new(size: u32) -> Slot {
        Slot { len: AtomicU32::new(0), words: (0..size.div_ceil(4)).map(|_| AtomicU32::new(0)).collect() }
    }
    fn put(&self, data: &[u8]) {
        for (w, b) in self.words.iter().zip(data.chunks(4)) {
            let mut word = [0u8; 4];
            word[..b.len()].copy_from_slice(b);
            w.store(u32::from_ne_bytes(word), Relaxed);
        }
        self.len.store(data.len() as u32, Relaxed);
    }
    fn take(&self) -> Vec<u8> {
        let len = (self.len.load(Relaxed) as usize).min(self.words.len() * 4);
        let mut out: Vec<u8> = self.words.iter().flat_map(|w| w.load(Relaxed).to_ne_bytes()).collect();
        out.truncate(len);
        out
    }
}

/// The reading side's own: never touched by write.
struct Reader {
    tokens: f64,
    at: Option<Instant>,
    slot: u32, // latest: the slot the reader holds
}

/// One channel, as the plugin declared it and the host took it.
pub struct Channel {
    pub id: u32,
    pub name: String,
    pub to_ui: bool,
    pub queue: bool,
    pub floats: bool,
    pub max_size: u32,
    pub max_rate: u32,
    slots: Box<[Slot]>,
    head: AtomicU32, // queue: the next the reader takes; latest: the published slot, with NEW
    tail: AtomicU32, // queue: the next the writer fills; latest: the writer's slot
    open_until: AtomicU64, // ns since Channels::epoch
    written: AtomicU64,
    dropped: AtomicU64,
    delivered: AtomicU64,
    reader: Mutex<Reader>,
}

/// A channel's description and counters, for session.status and the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelStatus {
    pub name: String,
    pub to_ui: bool,
    pub queue: bool,
    pub floats: bool,
    pub max_size: u32,
    pub max_rate: u32,
    pub written: u64,
    pub dropped: u64,
    pub delivered: u64,
}

/// Why a message was not taken.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    NoChannel,
    TooLong,
    NotFinite,
    OverRate,
}
impl Refusal {
    pub fn text(&self) -> &'static str {
        match self {
            Refusal::NoChannel => "No such channel to the plugin",
            Refusal::TooLong => "Message is longer than the channel's",
            Refusal::NotFinite => "Message has a number that is not finite",
            Refusal::OverRate => "Over the channel's rate",
        }
    }
}

/// Whether a channel's messages are floats, and those a UI is given now, oldest first.
pub type Messages = (bool, Vec<Vec<u8>>);

/// All of a plugin's channels, made once at init.
pub struct Channels {
    epoch: Instant,
    list: Box<[Channel]>,
}

/// The message is the channel's: no longer than it takes, and every float finite.
fn check(c: &Channel, data: &[u8]) -> Result<(), Refusal> {
    if data.len() > c.max_size as usize {
        return Err(Refusal::TooLong);
    }
    if c.floats && (!data.len().is_multiple_of(4) || data.chunks_exact(4).any(|b| !f32::from_ne_bytes([b[0], b[1], b[2], b[3]]).is_finite())) {
        return Err(Refusal::NotFinite);
    }
    Ok(())
}

impl Channels {
    /// The channels the declarations give, leaving out what ui-channel.h says is left out. Err: a channel to the plugin
    /// with no `receive`.
    pub fn new(infos: impl IntoIterator<Item = oscairn_ui_channel_info_t>, receives: bool) -> Result<Channels, String> {
        let mut list: Vec<Channel> = Vec::new();
        let mut total: u64 = 0;
        for info in infos.into_iter().take(OSCAIRN_UI_CHANNEL_MAX_CHANNELS as usize) {
            let name = name(&info.name);
            let taken = list.iter().any(|c| c.id == info.id || c.name == name);
            let known = info.direction <= OSCAIRN_UI_CHANNEL_TO_PLUGIN && info.kind <= OSCAIRN_UI_CHANNEL_QUEUE && info.type_ <= OSCAIRN_UI_CHANNEL_BYTES;
            let floats = info.type_ == OSCAIRN_UI_CHANNEL_FLOATS;
            let to_ui = info.direction == OSCAIRN_UI_CHANNEL_TO_UI;
            let queue = !to_ui || info.kind == OSCAIRN_UI_CHANNEL_QUEUE;
            let slots = if !to_ui { 0 } else if queue { QUEUE } else { LATEST };
            let room = u64::from(info.max_size) * u64::from(slots.max(1));
            if name.is_empty()
                || taken
                || !known
                || !(1..=OSCAIRN_UI_CHANNEL_MAX_SIZE).contains(&info.max_size)
                || (floats && !info.max_size.is_multiple_of(4))
                || info.max_rate == 0
                || total + room > u64::from(OSCAIRN_UI_CHANNEL_MAX_TOTAL)
            {
                continue;
            }
            if !to_ui && !receives {
                return Err("Incomplete ui-channel interface".into());
            }
            total += room;
            // A channel to the plugin has no slots: its message is handed over as it is sent.
            let max_rate = info.max_rate.min(OSCAIRN_UI_CHANNEL_MAX_RATE);
            list.push(Channel {
                id: info.id,
                name,
                to_ui,
                queue,
                floats,
                max_size: info.max_size,
                max_rate,
                slots: (0..slots).map(|_| Slot::new(info.max_size)).collect(),
                head: AtomicU32::new(if queue { 0 } else { 1 }),
                tail: AtomicU32::new(0),
                open_until: AtomicU64::new(0),
                written: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                delivered: AtomicU64::new(0),
                reader: Mutex::new(Reader { tokens: f64::from(burst(queue, max_rate)), at: None, slot: 2 }),
            });
        }
        Ok(Channels { epoch: Instant::now(), list: list.into() })
    }
    fn now(&self) -> u64 {
        self.epoch.elapsed().as_nanos() as u64
    }
    fn by_id(&self, id: u32) -> Option<&Channel> {
        self.list.iter().find(|c| c.id == id)
    }
    fn by_name(&self, name: &str) -> Option<&Channel> {
        self.list.iter().find(|c| c.name == name)
    }
    pub fn is_open(&self, id: u32) -> bool {
        self.by_id(id).is_some_and(|c| c.to_ui && c.open_until.load(Relaxed) > self.now())
    }

    /// Count an oversized write on an open channel without reading from the plugin's pointer.
    pub fn drop_oversized(&self, id: u32) {
        if let Some(c) = self.by_id(id).filter(|c| c.to_ui && c.open_until.load(Relaxed) > self.now()) {
            c.dropped.fetch_add(1, Relaxed);
        }
    }

    /// The audio thread's write (the one writer): copied into the channel's room, or refused. No wait, lock or allocation.
    pub fn write(&self, id: u32, data: &[u8]) -> bool {
        let Some(c) = self.by_id(id).filter(|c| c.to_ui) else { return false };
        if c.open_until.load(Relaxed) <= self.now() {
            return false; // nobody reads it: nothing taken, nothing counted
        }
        if check(c, data).is_err() {
            c.dropped.fetch_add(1, Relaxed);
            return false;
        }
        if c.queue {
            let tail = c.tail.load(Relaxed);
            if tail.wrapping_sub(c.head.load(Acquire)) >= QUEUE {
                c.dropped.fetch_add(1, Relaxed); // full: the newest is dropped
                return false;
            }
            c.slots[(tail % QUEUE) as usize].put(data);
            c.tail.store(tail.wrapping_add(1), Release);
        } else {
            let mine = c.tail.load(Relaxed);
            c.slots[mine as usize].put(data);
            let published = c.head.swap(mine | NEW, AcqRel);
            c.tail.store(published & LATEST, Relaxed);
        }
        c.written.fetch_add(1, Relaxed);
        true
    }

    /// What a UI is given from a channel to it now, oldest first, at most as many as its rate allows since the last read:
    /// a latest channel's newest message if it is new, a queue's waiting ones. Opens the channel. None: no such channel.
    pub fn read(&self, name: &str) -> Option<Messages> {
        let c = self.by_name(name).filter(|c| c.to_ui)?;
        c.open_until.store(self.now() + OPEN_FOR.as_nanos() as u64, Relaxed);
        let mut r = c.reader.lock().unwrap_or_else(PoisonError::into_inner);
        let budget = refill(&mut r, c.queue, c.max_rate);
        let mut out = Vec::new();
        if c.queue {
            let head = c.head.load(Relaxed);
            let n = c.tail.load(Acquire).wrapping_sub(head).min(QUEUE).min(budget);
            for k in 0..n {
                out.push(c.slots[(head.wrapping_add(k) % QUEUE) as usize].take());
            }
            c.head.store(head.wrapping_add(n), Release);
        } else if budget > 0 && c.head.load(Acquire) & NEW != 0 {
            r.slot = c.head.swap(r.slot, AcqRel) & LATEST;
            out.push(c.slots[r.slot as usize].take());
        }
        r.tokens -= out.len() as f64;
        c.delivered.fetch_add(out.len() as u64, Relaxed);
        Some((c.floats, out))
    }

    /// A UI's message to the plugin, checked and within the channel's rate; the caller hands it to the plugin's receive.
    pub fn send(&self, name: &str, data: &[u8]) -> Result<u32, Refusal> {
        let c = self.by_name(name).filter(|c| !c.to_ui).ok_or(Refusal::NoChannel)?;
        let refused = |why| {
            c.dropped.fetch_add(1, Relaxed);
            Err(why)
        };
        if let Err(why) = check(c, data) {
            return refused(why);
        }
        let mut r = c.reader.lock().unwrap_or_else(PoisonError::into_inner);
        if refill(&mut r, true, c.max_rate) == 0 {
            return refused(Refusal::OverRate);
        }
        r.tokens -= 1.;
        c.written.fetch_add(1, Relaxed);
        c.delivered.fetch_add(1, Relaxed);
        Ok(c.id)
    }

    pub fn status(&self) -> Vec<ChannelStatus> {
        self.list
            .iter()
            .map(|c| ChannelStatus {
                name: c.name.clone(),
                to_ui: c.to_ui,
                queue: c.queue,
                floats: c.floats,
                max_size: c.max_size,
                max_rate: c.max_rate,
                written: c.written.load(Relaxed),
                dropped: c.dropped.load(Relaxed),
                delivered: c.delivered.load(Relaxed),
            })
            .collect()
    }
}

/// The plugin's channels (main thread). None: it has none, or is not loaded.
fn of(s: &Host) -> Option<&Channels> {
    if !main(s) || s.plugin.get().is_null() {
        return None;
    }
    // SAFETY: made at initialize and freed at close, on this thread.
    unsafe { s.ui_channels.load(Acquire).as_ref() }
}
/// What a UI is given from the channel now (Channels::read). None: no such channel to the UI.
pub fn read(s: &Host, name: &str) -> Option<Messages> {
    of(s)?.read(name)
}
/// A UI's message, checked and handed to the plugin's receive on this (its main) thread.
pub fn send(s: &Host, name: &str, data: &[u8]) -> Result<(), Refusal> {
    let channels = of(s).ok_or(Refusal::NoChannel)?;
    let receive = s.ui_channel.get().and_then(|x| x.receive).ok_or(Refusal::NoChannel)?;
    let id = channels.send(name, data)?;
    s.live().call(receive, (id, data.as_ptr().cast::<std::ffi::c_void>(), data.len() as u32));
    Ok(())
}
pub fn status(s: &Host) -> Vec<ChannelStatus> {
    of(s).map(Channels::status).unwrap_or_default()
}

/// How many messages a channel may give at once: one for a latest, a second's worth up to a queue's length.
fn burst(queue: bool, rate: u32) -> u32 {
    if queue {
        rate.min(QUEUE)
    } else {
        1
    }
}
/// The reader's tokens refilled at `rate` a second since its last read, capped at its burst: how many it may take now.
fn refill(r: &mut Reader, queue: bool, rate: u32) -> u32 {
    let now = Instant::now();
    let cap = f64::from(burst(queue, rate));
    if let Some(at) = r.at {
        r.tokens = (r.tokens + now.duration_since(at).as_secs_f64() * f64::from(rate)).min(cap);
    }
    r.at = Some(now);
    r.tokens.max(0.).floor() as u32
}
fn name(chars: &[std::ffi::c_char; 64]) -> String {
    let bytes: Vec<u8> = chars.iter().map(|&c| c as u8).take_while(|&b| b != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn info(id: u32, name: &str, direction: u32, kind: u32, type_: u32, max_size: u32, max_rate: u32) -> oscairn_ui_channel_info_t {
        let mut i = oscairn_ui_channel_info_t { id, direction, kind, type_, max_size, max_rate, ..Default::default() };
        for (to, b) in i.name.iter_mut().zip(name.bytes()) {
            *to = b as std::ffi::c_char;
        }
        i
    }
    fn msgs(c: &Channels, name: &str) -> Option<Vec<Vec<u8>>> {
        c.read(name).map(|m| m.1)
    }
    fn floats(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|f| f.to_ne_bytes()).collect()
    }
    fn channels() -> Channels {
        Channels::new(
            [
                info(1, "meter", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_LATEST, OSCAIRN_UI_CHANNEL_FLOATS, 8, 1000),
                info(2, "events", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_QUEUE, OSCAIRN_UI_CHANNEL_BYTES, 4, 60),
                info(3, "browse", OSCAIRN_UI_CHANNEL_TO_PLUGIN, OSCAIRN_UI_CHANNEL_QUEUE, OSCAIRN_UI_CHANNEL_FLOATS, 8, 2),
            ],
            true,
        )
        .unwrap()
    }

    #[test]
    fn declarations_past_the_limits_are_left_out() {
        let mut too_many: Vec<_> = (0..40).map(|i| info(100 + i, &format!("c{i}"), 0, 0, 1, 4, 10)).collect();
        too_many.extend([
            info(1, "", 0, 0, 1, 4, 10),                                  // no name
            info(100, "dup-id", 0, 0, 1, 4, 10),                          // an id taken
            info(2, "c0", 0, 0, 1, 4, 10),                                // a name taken
            info(3, "dir", 2, 0, 1, 4, 10),                               // unknown direction
            info(4, "kind", 0, 2, 1, 4, 10),                              // unknown kind
            info(5, "type", 0, 0, 2, 4, 10),                              // unknown type
            info(6, "zero", 0, 0, 1, 0, 10),                              // no room
            info(7, "long", 0, 0, 1, OSCAIRN_UI_CHANNEL_MAX_SIZE + 1, 10), // too long
            info(8, "odd", 0, 0, 0, 6, 10),                               // floats not whole
            info(9, "still", 0, 0, 1, 4, 0),                              // no rate
        ]);
        for bad in &too_many[40..] {
            let copy = oscairn_ui_channel_info_t { name: bad.name, ..oscairn_ui_channel_info_t { id: bad.id, direction: bad.direction, kind: bad.kind, type_: bad.type_, max_size: bad.max_size, max_rate: bad.max_rate, ..Default::default() } };
            let alone = [info(100, "c0", 0, 0, 1, 4, 10), copy];
            assert_eq!(Channels::new(alone, false).unwrap().list.len(), 1, "left out: {:?}", name(&bad.name));
        }
        let c = Channels::new(too_many, false).unwrap();
        assert_eq!(c.list.len(), OSCAIRN_UI_CHANNEL_MAX_CHANNELS as usize, "no more than the limit is read");
        let c = Channels::new([info(1, "a", 0, 0, 1, 4, 10)].into_iter().chain((0..12).map(|i| info(10 + i, &format!("q{i}"), 0, 1, 1, OSCAIRN_UI_CHANNEL_MAX_SIZE, 10))), false).unwrap();
        assert_eq!(c.list.len(), 1, "a queue past the total room is left out: {:?}", c.status());
        let fast = Channels::new([info(1, "fast", 0, 0, 1, 4, 100_000)], false).unwrap();
        assert_eq!(fast.list[0].max_rate, OSCAIRN_UI_CHANNEL_MAX_RATE, "a rate past the limit is the limit");
        assert!(Channels::new([info(1, "in", 1, 1, 1, 4, 10)], false).is_err(), "a channel to the plugin needs receive");
    }

    #[test]
    fn a_closed_channel_takes_nothing_and_hostile_writes_are_refused_and_counted() {
        let c = channels();
        assert!(!c.write(1, &floats(&[1.0])), "nobody reads it yet");
        assert!(!c.is_open(1));
        assert_eq!(msgs(&c, "meter"), Some(vec![]));
        assert!(c.is_open(1));
        assert!(!c.write(99, &floats(&[1.0])), "no such channel");
        assert!(!c.write(3, &floats(&[1.0])), "a channel to the plugin is not written");
        assert!(!c.write(1, &floats(&[1.0, 2.0, 3.0])), "too long");
        assert!(!c.write(1, &floats(&[f32::NAN])), "not finite");
        assert!(!c.write(1, &[0, 0, 0]), "not whole floats");
        assert_eq!(c.status()[0].dropped, 3);
        assert_eq!(msgs(&c, "nothing"), None);
        assert_eq!(msgs(&c, "browse"), None, "a channel to the plugin is not read");
    }

    #[test]
    fn a_latest_channel_gives_the_newest_once() {
        let c = channels();
        msgs(&c, "meter");
        for v in 1..=5 {
            assert!(c.write(1, &floats(&[v as f32, 0.0])));
        }
        assert_eq!(msgs(&c, "meter"), Some(vec![floats(&[5.0, 0.0])]), "the newest replaced the rest unread");
        assert_eq!(msgs(&c, "meter"), Some(vec![]), "and is given once");
        let s = &c.status()[0];
        assert_eq!((s.written, s.dropped, s.delivered), (5, 0, 1));
    }

    #[test]
    fn a_queue_keeps_order_drops_the_newest_when_full_and_gives_no_more_than_its_rate() {
        let c = channels();
        msgs(&c, "events");
        for k in 0..QUEUE + 3 {
            assert_eq!(c.write(2, &k.to_ne_bytes()), k < QUEUE, "message {k}");
        }
        let got = msgs(&c, "events").unwrap();
        assert_eq!(got.len(), QUEUE as usize, "a full burst at once");
        assert!(got.iter().enumerate().all(|(k, m)| *m == (k as u32).to_ne_bytes()), "in order");
        assert!(c.write(2, &[7]));
        assert_eq!(msgs(&c, "events"), Some(vec![]), "the burst is spent: nothing until the rate allows");
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(msgs(&c, "events"), Some(vec![vec![7]]), "a short message keeps its length");
        assert_eq!(c.status()[1].dropped, 3);
    }

    #[test]
    fn messages_to_the_plugin_are_checked_and_held_to_their_rate() {
        let c = channels();
        assert_eq!(c.send("meter", &[]), Err(Refusal::NoChannel), "a channel to the UI is not sent on");
        assert_eq!(c.send("none", &[]), Err(Refusal::NoChannel));
        assert_eq!(c.send("browse", &floats(&[1.0, 2.0, 3.0])), Err(Refusal::TooLong));
        assert_eq!(c.send("browse", &floats(&[f32::INFINITY])), Err(Refusal::NotFinite));
        assert_eq!(c.send("browse", &floats(&[1.0])), Ok(3));
        assert_eq!(c.send("browse", &floats(&[2.0])), Ok(3));
        assert_eq!(c.send("browse", &floats(&[3.0])), Err(Refusal::OverRate), "two a second");
        let s = &c.status()[2];
        assert_eq!((s.written, s.dropped, s.delivered), (2, 3, 2));
    }

    /// A writer flooding a latest channel without a pause while a reader reads: the reader is never starved, every message
    /// it reads is one written whole (never torn), and they only go forward.
    #[test]
    fn a_flooded_latest_channel_is_never_torn() {
        let c = Arc::new(Channels::new([info(1, "scope", 0, 0, 0, 4096, 60)], false).unwrap());
        msgs(&c, "scope");
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let (c, stop) = (c.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut frame = [0f32; 1024];
                let mut n = 0u32;
                while !stop.load(Relaxed) {
                    n += 1;
                    frame.iter_mut().for_each(|v| *v = n as f32);
                    c.write(1, bytemuck(&frame));
                }
                n
            })
        };
        let mut last = 0.0;
        let mut seen = 0;
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end {
            c.list[0].reader.lock().unwrap().tokens = 1.; // read as fast as possible: the rate is tested above
            for m in msgs(&c, "scope").unwrap() {
                let v: Vec<f32> = m.chunks_exact(4).map(|b| f32::from_ne_bytes(b.try_into().unwrap())).collect();
                assert_eq!(v.len(), 1024);
                assert!(v.iter().all(|x| *x == v[0]), "a torn frame");
                assert!(v[0] > last, "frames go forward");
                last = v[0];
                seen += 1;
            }
        }
        stop.store(true, Relaxed);
        let written = writer.join().unwrap();
        assert!(seen > 10 && written as f32 >= last, "{seen} read of {written}");
    }
    fn bytemuck(v: &[f32]) -> &[u8] {
        // SAFETY: f32 has no padding and u8 no alignment.
        unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
    }
}
