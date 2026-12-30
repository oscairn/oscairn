// SPDX-License-Identifier: AGPL-3.0-or-later
//! Recording (RFC 0020): port of `core/engine/src/recorder.{h,cpp}` split into control-thread
//! [`Recorder`] and audio-thread [`RecorderAudio`], matching [`Graph`](crate::graph::Graph) and
//! [`GraphAudio`].
//!
//! The audio thread copies each tap's block into a ring preallocated on the control thread; a
//! writer thread turns the rings into a take's files. **The audio thread never allocates, locks,
//! or touches a file.** Sample and note rings use relaxed atomics so concurrent torn reads when
//! the audio thread laps a stalled writer are data-race-free under Rust's memory model and TSan.
//!
//! Rings count on the engine's timeline, so a take is a span of it: its first sample may be in the
//! past (the retroactive rings, always armed outside a take, hold the last minutes) or on a coming
//! bar line. A tap's sources are compiled on the control thread into a `Table` handed to the audio
//! thread through an atomic pointer protected by a hazard pointer, so a fader move during a take
//! changes what the next blocks record without touching the take's files.

use crate::event::{Event, CORE_SPACE, EXPR_ID, EXPR_NOTE, EXPR_VALUE, MIDI, NOTE_CHOKE, NOTE_EXPRESSION, NOTE_ID, NOTE_OFF, NOTE_ON, NOTE_VELOCITY, PRESSURE};
use crate::graph::{GraphAudio, Listener, GRAPH_INPUT, GRAPH_OUTPUT, MAX_AUDIO_CHANNELS};
use clap_sys::events::{clap_event_transport, CLAP_TRANSPORT_IS_PLAYING};
use clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR;
use std::cell::UnsafeCell;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{fence, AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Events a notes ring holds (`Recorder::noteCapacity`).
pub const NOTE_CAPACITY: usize = 65_536;
/// Sentinel for an unset timeline frame (`UINT64_MAX`).
const UNSET: u64 = u64::MAX;
/// Size in bytes of one note ring entry (`Recorder::Notes::Note`).
pub const NOTE_EVENT_BYTES: u64 = 16;

/// Channel `to` of the tap gets channel `channel` of `node`'s audio outputs (port order;
/// `GRAPH_INPUT`: an external input channel, `GRAPH_OUTPUT`: an output channel), times `gain`,
/// summed; and by the graph's live gains in `live`, ramped as the graph ramps them.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub node: u32,
    pub channel: u32,
    pub to: u32,
    pub gain: f32,
    pub live: [u8; 4],
}

impl Default for Source {
    fn default() -> Self {
        Self { node: 0, channel: 0, to: 0, gain: 1.0, live: [0; 4] }
    }
}

/// One WAV file of a take.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioTap {
    pub name: String,
    pub channels: u32,
    pub sources: Vec<Source>,
}

/// One track of the take's MIDI file: the events these nodes receive (`emitted`: send).
/// `GRAPH_INPUT`: the events entering the graph, handed over via [`RecorderAudio::graph_events`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteTap {
    pub name: String,
    pub nodes: Vec<u32>,
    pub emitted: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taps {
    pub audio: Vec<AudioTap>,
    pub notes: Vec<NoteTap>,
}

/// Frames from the take's start written as silence after a ring overrun.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overrun {
    pub start: u64,
    pub frames: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Take {
    pub take: u32,
    pub state: String, // waiting, recording, finishing, done, failed
    pub folder: String,
    pub error: String,
    pub files: Vec<String>,
    pub start: u64,  // the first sample on the engine's timeline
    pub frames: u64, // written to each file so far
    pub overruns: Vec<Overrun>,
    pub dropped_notes: u64, // lapped in the notes ring, or the event has no MIDI form
    pub sample_rate: f64,
    pub behind: bool,  // the writer is more than half a ring behind: falling behind, nothing lost yet
    pub playing: bool, // being played back (the session's)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum From {
    #[default]
    Now,
    SecondsAgo,
    NextBar,
    LastBar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Until {
    #[default]
    Stop,
    Seconds,
    Bars,
}

/// Where a take starts and ends (RFC 0020, "Start and stop").
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Start {
    pub from: From,
    pub seconds: f64, // SecondsAgo
    pub until: Until,
    pub length: f64, // seconds or bars
    pub keep_going: bool,
}

/// Failures returned by control-thread recorder operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(String), // std::invalid_argument
    Busy(String),    // std::logic_error
    Retro(String),   // std::out_of_range
    Io(String),      // filesystem / other exception
}

#[cfg(unix)]
fn mlock_slice(data: &[AtomicU32]) {
    extern "C" {
        fn mlock(addr: *const std::ffi::c_void, len: usize) -> std::ffi::c_int;
    }
    if !data.is_empty() {
        // SAFETY: best-effort lock of `data`'s valid allocation; failure is ignored.
        let _ = unsafe { mlock(data.as_ptr().cast(), std::mem::size_of_val(data)) };
    }
}

#[cfg(unix)]
fn munlock_slice(data: &[AtomicU32]) {
    extern "C" {
        fn munlock(addr: *const std::ffi::c_void, len: usize) -> std::ffi::c_int;
    }
    if !data.is_empty() {
        // SAFETY: matches `mlock_slice` on the same valid allocation.
        let _ = unsafe { munlock(data.as_ptr().cast(), std::mem::size_of_val(data)) };
    }
}

#[cfg(windows)]
fn mlock_slice(data: &[AtomicU32]) {
    crate::worker::sys::lock_memory(data); // best effort, as above
}
#[cfg(windows)]
fn munlock_slice(data: &[AtomicU32]) {
    crate::worker::sys::unlock_memory(data);
}

struct Ring {
    data: Box<[AtomicU32]>,         // interleaved f32 bits, `capacity` frames; frame t at t % capacity
    block: UnsafeCell<Box<[f32]>>,  // planar, one block: audio-thread-only scratch buffer
    block_len: usize,
    channels: u32,
    capacity: u64,
    written: AtomicU64, // the timeline after the last frame written
    first: AtomicU64,   // the timeline's first frame written
}

// SAFETY: `data`, `written`, and `first` are atomic; `block` is accessed exclusively by the single
// audio thread inside `RecorderAudio::end` (which takes `&mut self`).
unsafe impl Send for Ring {}
// SAFETY: as above.
unsafe impl Sync for Ring {}

impl Ring {
    fn new(channels: u32, capacity: u64, max_frames: u32) -> Result<Arc<Self>, Error> {
        let data_len = usize::try_from(capacity)
            .ok()
            .and_then(|c| c.checked_mul(channels as usize))
            .ok_or_else(|| Error::Invalid("ring buffer size overflow".into()))?;
        let block_len = (max_frames as usize)
            .checked_mul(channels as usize)
            .ok_or_else(|| Error::Invalid("block buffer size overflow".into()))?;
        // Memory that is not there refuses the take, as the C++'s std::bad_alloc does, rather than ending the engine.
        let refused = |_| Error::Io("std::bad_alloc".into());
        let mut data = Vec::new();
        data.try_reserve_exact(data_len).map_err(refused)?;
        data.resize_with(data_len, || AtomicU32::new(0));
        let data = data.into_boxed_slice();
        mlock_slice(&data);
        let mut block = Vec::new();
        block.try_reserve_exact(block_len).map_err(refused)?;
        block.resize(block_len, 0.0_f32);
        let block = UnsafeCell::new(block.into_boxed_slice());
        Ok(Arc::new(Self { data, block, block_len, channels, capacity, written: AtomicU64::new(0), first: AtomicU64::new(UNSET) }))
    }

    fn bytes(&self) -> u64 {
        (self.data.len().saturating_add(self.block_len) as u64).saturating_mul(4)
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        munlock_slice(&self.data);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Note {
    frame: u64,
    track: u16,
    size: u8, // 0: tempo (bytes = us/quarter); 4: no MIDI form (counted)
    bytes: [u8; 3],
}

impl Note {
    fn pack(self) -> [u64; 2] {
        let meta = u64::from(self.track)
            | (u64::from(self.size) << 16)
            | (u64::from(self.bytes[0]) << 24)
            | (u64::from(self.bytes[1]) << 32)
            | (u64::from(self.bytes[2]) << 40);
        [self.frame, meta]
    }

    fn unpack(words: [u64; 2]) -> Self {
        let meta = words[1];
        Self {
            frame: words[0],
            track: (meta & 0xFFFF) as u16,
            size: ((meta >> 16) & 0xFF) as u8,
            bytes: [((meta >> 24) & 0xFF) as u8, ((meta >> 32) & 0xFF) as u8, ((meta >> 40) & 0xFF) as u8],
        }
    }
}

struct Notes {
    events: Box<[[AtomicU64; 2]]>,
    head: AtomicU64,
    quarter: AtomicU32, // audio thread: the tempo last noted
}

impl Notes {
    fn new() -> Arc<Self> {
        let mut events = Vec::with_capacity(NOTE_CAPACITY);
        events.resize_with(NOTE_CAPACITY, || [AtomicU64::new(0), AtomicU64::new(0)]);
        Arc::new(Self { events: events.into_boxed_slice(), head: AtomicU64::new(0), quarter: AtomicU32::new(0) })
    }

    const fn bytes() -> u64 {
        (NOTE_CAPACITY as u64) * NOTE_EVENT_BYTES
    }

    fn push(&self, note: Note) {
        let head = self.head.load(Ordering::Relaxed);
        let [w0, w1] = note.pack();
        let slot = &self.events[(head as usize) % NOTE_CAPACITY];
        slot[0].store(w0, Ordering::Relaxed);
        slot[1].store(w1, Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
    }

    fn read(&self, index: u64) -> Note {
        let slot = &self.events[(index as usize) % NOTE_CAPACITY];
        Note::unpack([slot[0].load(Ordering::Relaxed), slot[1].load(Ordering::Relaxed)])
    }
}

struct Player {
    take: u32,
    channels: u32,
    samples: Box<[f32]>, // interleaved
    frames: u64,
    position: AtomicU64,
    ended: AtomicBool,
}

#[derive(Default)]
struct Set {
    rings: Vec<Arc<Ring>>,
    notes: Option<Arc<Notes>>,
    taps: Taps,
}

struct Feed {
    ring: Arc<Ring>,
    sources: Vec<Source>,
}

struct NoteFeed {
    ring: Arc<Notes>,
    taps: Vec<NoteTap>,
}

struct Table {
    audio: Vec<Feed>,
    notes: Vec<NoteFeed>,
    player: Option<Arc<Player>>,
}

/// A published table, owned by raw pointer: a `Box` would assert unique access while the audio thread reads it.
struct Owned(*mut Table);

// SAFETY: the table is freed only on the control thread, once neither `table` nor `in_use` points to it.
unsafe impl Send for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: made by `Box::into_raw` in `publish`, freed only here.
        drop(unsafe { Box::from_raw(self.0) });
    }
}

struct Active {
    id: u32,
    folder: PathBuf,
    description: String,
    names: Vec<String>,  // audio taps'
    tracks: Vec<String>, // note taps'
    rings: Vec<Arc<Ring>>,
    notes: Option<Arc<Notes>>,
    fresh: bool,
    back: bool,
    length: u64, // frames; 0: until stopped
    start: AtomicU64,
    end: AtomicU64,
    settled: AtomicBool,
    tempo: f64,
    beat: f64,
    abort: AtomicBool,
    done: AtomicBool,
    status: Mutex<Take>,
}

struct LiveTake {
    active: Arc<Active>,
    own: Set,
    own_of: Vec<usize>,
    fed: bool,
    writer: Option<JoinHandle<()>>,
}

/// Shared state between [`Recorder`] (control thread) and [`RecorderAudio`] (audio thread).
struct Shared {
    table: AtomicPtr<Table>,
    in_use: AtomicPtr<Table>,
    /// Owned tables kept alive until neither `table` nor `in_use` points to them.
    /// **Control thread only** (and `Drop for Shared`); the audio thread never locks this.
    tables: Mutex<Vec<Owned>>,
    hold: AtomicBool,
    // Sequence lock for the last block's timeline and transport.
    clock_sequence: AtomicU32,
    clock_time: AtomicU64,
    clock_end: AtomicU64,
    clock_tempo: AtomicU64, // f64 bits
    clock_beat: AtomicU64,  // f64 bits
    clock_bar_beats: AtomicU64, // f64 bits
    clock_playing: AtomicBool,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            table: AtomicPtr::new(null_mut()),
            in_use: AtomicPtr::new(null_mut()),
            tables: Mutex::new(Vec::new()),
            hold: AtomicBool::new(false),
            clock_sequence: AtomicU32::new(0),
            clock_time: AtomicU64::new(0),
            clock_end: AtomicU64::new(0),
            clock_tempo: AtomicU64::new(120.0_f64.to_bits()),
            clock_beat: AtomicU64::new(0.0_f64.to_bits()),
            clock_bar_beats: AtomicU64::new(4.0_f64.to_bits()),
            clock_playing: AtomicBool::new(false),
        }
    }
}

#[derive(Clone, Copy)]
struct Clock {
    time: u64,
    end: u64,
    tempo: f64,
    beat: f64,
    bar_beats: f64,
    playing: bool,
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn quote(s: &str) -> String {
    let mut r = String::with_capacity(s.len() + 2);
    r.push('"');
    for b in s.chars() {
        match b {
            '"' => r.push_str("\\\""),
            '\\' => r.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(r, "\\u{:04x}", c as u32);
            }
            c => r.push(c),
        }
    }
    r.push('"');
    r
}

/// Characters FAT and exFAT refuse (RFC 0020: SD cards and USB drives use them).
fn safe_name(s: &str) -> String {
    let mut out: String = s.chars().map(|c| if (c as u32) < 0x20 || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    while out.ends_with([' ', '.']) {
        out.pop();
    }
    if out.is_empty() { "Tap".to_owned() } else { out }
}

fn add_overrun(t: &mut Take, start: u64, frames: u64) {
    t.overruns.push(Overrun { start, frames });
    t.overruns.sort_by_key(|o| o.start);
    let mut merged: Vec<Overrun> = Vec::with_capacity(t.overruns.len());
    for o in &t.overruns {
        if let Some(last) = merged.last_mut() {
            let last_end = last.start.saturating_add(last.frames);
            if o.start <= last_end {
                let new_end = last_end.max(o.start.saturating_add(o.frames));
                last.frames = new_end - last.start;
                continue;
            }
        }
        merged.push(*o);
    }
    t.overruns = merged;
}

fn capacity_for(seconds: f64, sample_rate: f64, max_frames: u32) -> u64 {
    let raw = (seconds * sample_rate).ceil();
    let frames = if raw.is_finite() && raw > 0.0 { raw as u64 } else { 0 };
    frames.max(4_u64.saturating_mul(u64::from(max_frames)))
}

fn quarter_of(tempo: f64) -> u32 {
    let safe_tempo = if tempo.is_finite() { tempo.max(1.0) } else { 120.0 };
    let q = (60e6 / safe_tempo).round();
    if q.is_finite() { (q as i64).clamp(1, 0xFF_FFFF) as u32 } else { 500_000 }
}

fn round_nonneg_u64(v: f64) -> u64 {
    if !v.is_finite() || v <= 0.0 {
        0
    } else if v >= u64::MAX as f64 {
        u64::MAX
    } else {
        v.round() as u64
    }
}

/// The header `Wav` writes: RIFF, room for `ds64`, `fmt `, `fact`, and `data`'s own 8 bytes.
const WAV_HEADER: usize = 94;

struct Wav {
    file: Option<File>,
    channels: u32,
    frames: u64,
    /// The largest size a RIFF header is given (u32::MAX; tests: less): past it the file is RF64.
    riff_limit: u64,
}

impl Wav {
    /// RIFF with a `JUNK` chunk; past what its 32-bit sizes hold, RF64 with the 64-bit ones in that chunk's place, as
    /// `ds64` (EBU Tech 3306).
    fn header(&self, sample_rate: f64) -> [u8; WAV_HEADER] {
        let data = self.frames.saturating_mul(u64::from(self.channels)).saturating_mul(4);
        let riff = data.saturating_add(WAV_HEADER as u64 - 8);
        let large = riff > self.riff_limit;
        let short = |size: u64| if large { u32::MAX } else { size as u32 }.to_le_bytes();
        let rate = if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate as u32 } else { 48_000 };
        let byte_rate = rate.wrapping_mul(self.channels).wrapping_mul(4);
        let block_align = (self.channels.wrapping_mul(4)) as u16;
        let mut h = [0_u8; WAV_HEADER];
        h[0..4].copy_from_slice(if large { b"RF64" } else { b"RIFF" });
        h[4..8].copy_from_slice(&short(riff));
        h[8..12].copy_from_slice(b"WAVE");
        h[12..16].copy_from_slice(if large { b"ds64" } else { b"JUNK" });
        h[16..20].copy_from_slice(&28_u32.to_le_bytes());
        if large {
            h[20..28].copy_from_slice(&riff.to_le_bytes());
            h[28..36].copy_from_slice(&data.to_le_bytes());
            h[36..44].copy_from_slice(&self.frames.to_le_bytes());
        } // and no table of other large chunks
        h[48..52].copy_from_slice(b"fmt ");
        h[52..56].copy_from_slice(&18_u32.to_le_bytes());
        h[56..58].copy_from_slice(&3_u16.to_le_bytes());
        h[58..60].copy_from_slice(&(self.channels as u16).to_le_bytes());
        h[60..64].copy_from_slice(&rate.to_le_bytes());
        h[64..68].copy_from_slice(&byte_rate.to_le_bytes());
        h[68..70].copy_from_slice(&block_align.to_le_bytes());
        h[70..72].copy_from_slice(&32_u16.to_le_bytes());
        h[74..78].copy_from_slice(b"fact");
        h[78..82].copy_from_slice(&4_u32.to_le_bytes());
        h[82..86].copy_from_slice(&short(self.frames));
        h[86..90].copy_from_slice(b"data");
        h[90..94].copy_from_slice(&short(data));
        h
    }

    fn write_header(&mut self, sample_rate: f64) -> bool {
        let h = self.header(sample_rate);
        let Some(file) = self.file.as_mut() else { return false };
        file.seek(SeekFrom::Start(0)).is_ok() && file.write_all(&h).is_ok() && file.seek(SeekFrom::End(0)).is_ok()
    }
}

fn write_var_len(out: &mut Vec<u8>, mut v: u32) {
    let mut b = [0_u8; 5];
    let mut n = 0;
    loop {
        b[n] = (v & 0x7F) as u8;
        n += 1;
        v >>= 7;
        if v == 0 {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        out.push(b[n] | if n > 0 { 0x80 } else { 0 });
    }
}

/// A Standard MIDI File, type 1, 960 ticks per quarter (RFC 0020): track 0 the tempo map,
/// then one track per note tap.
fn write_midi(path: &Path, names: &[String], notes: &[Note], sample_rate: f64) -> bool {
    const PPQ: f64 = 960.0;
    let sr = if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { 48_000.0 };
    struct Segment {
        frame: u64,
        tick: f64,
        quarter: u32,
    }
    let mut tempo: Vec<Segment> = Vec::new();
    for n in notes {
        if n.size == 0 {
            let q = ((u32::from(n.bytes[0]) << 16) | (u32::from(n.bytes[1]) << 8) | u32::from(n.bytes[2])).max(1);
            let tick = match tempo.last() {
                None => 0.0,
                Some(prev) => prev.tick + (n.frame.saturating_sub(prev.frame) as f64) * PPQ * 1e6 / (f64::from(prev.quarter) * sr),
            };
            tempo.push(Segment { frame: n.frame, tick, quarter: q });
        }
    }
    if tempo.is_empty() {
        tempo.push(Segment { frame: 0, tick: 0.0, quarter: 500_000 });
    }
    let tick_of = |frame: u64| -> u32 {
        let idx = tempo.partition_point(|s| s.frame <= frame);
        let s = if idx == 0 { &tempo[0] } else { &tempo[idx - 1] };
        let t = (s.tick + ((frame as f64) - (s.frame as f64)) * PPQ * 1e6 / (f64::from(s.quarter) * sr)).round();
        if t.is_finite() && t > 0.0 { t.min(u32::MAX as f64) as u32 } else { 0 }
    };
    let track = |index: Option<usize>, name: &str| -> Vec<u8> {
        let mut body = Vec::new();
        if !name.is_empty() {
            body.extend_from_slice(&[0x00, 0xFF, 0x03]);
            write_var_len(&mut body, name.len() as u32);
            body.extend_from_slice(name.as_bytes());
        }
        let mut last = 0_u32;
        for n in notes {
            let keep = match index {
                None => n.size == 0,
                Some(i) => n.size != 0 && n.size != 4 && usize::from(n.track) == i,
            };
            if !keep {
                continue;
            }
            let tick = tick_of(n.frame).max(last);
            write_var_len(&mut body, tick - last);
            last = tick;
            if n.size == 0 {
                body.extend_from_slice(&[0xFF, 0x51, 0x03, n.bytes[0], n.bytes[1], n.bytes[2]]);
            } else {
                let len = usize::from(n.size).min(3);
                body.extend_from_slice(&n.bytes[..len]);
            }
        }
        body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let mut chunk = Vec::with_capacity(8 + body.len());
        chunk.extend_from_slice(b"MTrk");
        chunk.extend_from_slice(&(body.len() as u32).to_be_bytes());
        chunk.extend_from_slice(&body);
        chunk
    };
    let mut out = Vec::new();
    let count = (names.len() + 1).min(u16::MAX as usize) as u16;
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6_u32.to_be_bytes());
    out.extend_from_slice(&1_u16.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&(PPQ as u16).to_be_bytes());
    out.extend_from_slice(&track(None, ""));
    for (i, name) in names.iter().enumerate() {
        out.extend_from_slice(&track(Some(i), name));
    }
    fs::write(path, &out).is_ok()
}

fn write_sidecar(a: &Active, sample_rate: f64, t: &Take, first_note: Option<u64>) {
    let mut files = String::new();
    for i in 0..a.names.len() {
        if !files.is_empty() {
            files.push(',');
        }
        let file_name = t.files.get(i).map_or("", String::as_str);
        let ch = a.rings.get(i).map_or(0, |r| r.channels);
        files.push_str(&format!(r#"{{"file":{},"name":{},"channels":{ch}}}"#, quote(file_name), quote(&a.names[i])));
    }
    if !a.tracks.is_empty() {
        let tracks: Vec<String> = a.tracks.iter().map(|n| quote(n)).collect();
        if !files.is_empty() {
            files.push(',');
        }
        let midi_name = t.files.last().map_or("", String::as_str);
        files.push_str(&format!(r#"{{"file":{},"tracks":[{}]}}"#, quote(midi_name), tracks.join(",")));
    }
    let overruns: Vec<String> = t.overruns.iter().map(|o| format!("[{},{}]", o.start, o.frames)).collect();
    let first = match first_note {
        Some(f) => f.to_string(),
        None => "null".to_owned(),
    };
    let text = format!(
        r#"{{"format":"oscairn.take","version":1,"take":{},"description":{},"sampleRate":{},"start":{},"frames":{},"tempo":{},"beat":{},"state":{},"error":{},"files":[{files}],"overruns":[{}],"droppedNotes":{},"firstNote":{first}}}"#,
        t.take,
        quote(&a.description),
        sample_rate,
        t.start,
        t.frames,
        a.tempo,
        a.beat,
        quote(&t.state),
        quote(&t.error),
        overruns.join(","),
        t.dropped_notes,
    ) + "\n";
    let tmp = a.folder.join("take.json.tmp");
    let _ = fs::write(&tmp, text.as_bytes());
    let _ = fs::rename(&tmp, a.folder.join("take.json"));
}

struct WriterContext {
    sample_rate: f64,
    max_frames: u32,
    reserve: u64,
    riff_limit: u64,
    disk_space: Option<fn(&Path) -> Option<u64>>,
    shared: Arc<Shared>,
}

fn writer_main(a: &Active, x: &WriterContext) {
    let sample_rate = x.sample_rate;
    let max_frames = u64::from(x.max_frames);
    let mut status = lock_unpoisoned(&a.status).clone();
    let mut files: Vec<Wav> = a.rings.iter().map(|r| Wav { file: None, channels: r.channels, frames: 0, riff_limit: x.riff_limit }).collect();
    let mut error = String::new();
    for (i, w) in files.iter_mut().enumerate() {
        if !error.is_empty() {
            break;
        }
        let fname = &status.files[i];
        match File::create(a.folder.join(fname)) {
            Ok(f) => {
                w.file = Some(f);
                if !w.write_header(sample_rate) {
                    error = format!("cannot write {fname}: write failed");
                }
            }
            Err(e) => error = format!("cannot write {fname}: {e}"),
        }
    }
    let lapped = |ring: &Ring, written: u64| -> u64 { written.saturating_add(max_frames).saturating_sub(ring.capacity) };
    let mut start = a.start.load(Ordering::SeqCst);
    for ring in &a.rings {
        while ring.first.load(Ordering::Acquire) == UNSET && a.end.load(Ordering::SeqCst) == UNSET && !a.abort.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(2));
        }
        let first = ring.first.load(Ordering::Acquire);
        if first == UNSET {
            let end_val = a.end.load(Ordering::SeqCst);
            start = start.max(if end_val == UNSET { start } else { end_val });
            continue;
        }
        if a.fresh || a.back {
            start = start.max(first);
        }
        if a.back {
            let margin = (ring.capacity / 4).min(round_nonneg_u64(2.0 * sample_rate));
            start = start.max(lapped(ring, ring.written.load(Ordering::Acquire).saturating_add(margin)));
        }
    }
    a.start.store(start, Ordering::SeqCst);
    if a.length > 0 {
        a.end.store(start.saturating_add(a.length), Ordering::SeqCst);
    }
    a.settled.store(true, Ordering::Release);
    status.start = start;
    write_sidecar(a, sample_rate, &status, None);

    let second = round_nonneg_u64(sample_rate).max(max_frames).max(1);
    let mut chunk_bytes: Vec<u8> = Vec::new();
    let mut read = vec![start; files.len()];
    let mut notes: Vec<Note> = Vec::new();
    let mut first_note: Option<u64> = None;
    let mut dropped = 0_u64;
    let mut quarter = 0_u32;
    let mut tail = a.notes.as_ref().map_or(0, |n| {
        let head = n.head.load(Ordering::Acquire);
        head.saturating_sub((NOTE_CAPACITY as u64) - 1)
    });
    let mut last_header = Instant::now();

    let write_frames = |w: &mut Wav, data: &[u8], frames: u64, error: &mut String| -> bool {
        let bytes = data.len() as u64;
        if let Some(check) = x.disk_space {
            if let Some(avail) = check(&a.folder) {
                if avail < x.reserve.saturating_add(bytes) {
                    *error = "diskFull".to_owned();
                    return false;
                }
            }
        }
        if let Some(file) = w.file.as_mut() {
            if let Err(e) = file.write_all(data) {
                *error = format!("write failed: {e}");
                return false;
            }
        } else {
            *error = "write failed: file closed".to_owned();
            return false;
        }
        w.frames = w.frames.saturating_add(frames);
        true
    };

    while error.is_empty() {
        let abort = a.abort.load(Ordering::SeqCst);
        if x.shared.hold.load(Ordering::SeqCst) && !abort {
            thread::sleep(Duration::from_millis(2));
            continue;
        }
        let end_at = a.end.load(Ordering::Acquire);
        let ended = end_at != UNSET;
        let end = if ended { end_at.max(start) } else { UNSET };
        let now = x.shared.clock_end.load(Ordering::Acquire);
        let mut moved = false;
        let mut all = true;
        let mut behind = false;

        for (i, w) in files.iter_mut().enumerate() {
            if !error.is_empty() {
                break;
            }
            let ring = &a.rings[i];
            let pos = read[i];
            let ch = ring.channels as usize;
            let chunk_frames = second.min((ring.capacity / 2).max(1));
            let written = ring.written.load(Ordering::Acquire);
            let until = written.min(end);
            behind = behind || (written > pos && written - pos > ring.capacity / 2);
            if until <= pos || (until - pos < chunk_frames && !ended && !abort && pos >= lapped(ring, written)) {
                continue;
            }
            let lost = lapped(ring, written).min(until);
            if pos < lost {
                let frames = (lost - pos).min(chunk_frames);
                let byte_len = (frames as usize).saturating_mul(ch).saturating_mul(4);
                chunk_bytes.clear();
                chunk_bytes.resize(byte_len, 0);
                if !write_frames(w, &chunk_bytes, frames, &mut error) {
                    break;
                }
                add_overrun(&mut status, pos - start, frames);
                read[i] = pos + frames;
                moved = true;
                continue;
            }
            let frames = (until - pos).min(chunk_frames);
            let sample_count = (frames as usize).saturating_mul(ch);
            chunk_bytes.resize(sample_count.saturating_mul(4), 0);
            let at = (pos % ring.capacity) as usize;
            let first = (frames as usize).min((ring.capacity as usize) - at);
            let mut dst = 0;
            for src in (at * ch)..((at + first) * ch) {
                let bits = ring.data[src].load(Ordering::Relaxed);
                chunk_bytes[dst..dst + 4].copy_from_slice(&bits.to_le_bytes());
                dst += 4;
            }
            let rem = (frames as usize) - first;
            for src in 0..(rem * ch) {
                let bits = ring.data[src].load(Ordering::Relaxed);
                chunk_bytes[dst..dst + 4].copy_from_slice(&bits.to_le_bytes());
                dst += 4;
            }
            fence(Ordering::Acquire);
            let torn = lapped(ring, ring.written.load(Ordering::Relaxed)).min(pos + frames);
            if pos < torn {
                let torn_frames = torn - pos;
                let zero_bytes = (torn_frames as usize).saturating_mul(ch).saturating_mul(4).min(chunk_bytes.len());
                chunk_bytes[..zero_bytes].fill(0);
                add_overrun(&mut status, pos - start, torn_frames);
            }
            if !write_frames(w, &chunk_bytes, frames, &mut error) {
                break;
            }
            read[i] = pos + frames;
            moved = true;
        }

        if let Some(note_ring) = &a.notes {
            let cap = NOTE_CAPACITY as u64;
            let head = note_ring.head.load(Ordering::Acquire);
            if head > tail.saturating_add(cap - 1) {
                let new_tail = head - (cap - 1);
                dropped = dropped.saturating_add(new_tail - tail);
                tail = new_tail;
            }
            let from = notes.len();
            let copied_from = tail;
            while tail < head {
                notes.push(note_ring.read(tail));
                tail += 1;
            }
            fence(Ordering::Acquire);
            let again = note_ring.head.load(Ordering::Relaxed);
            if again.saturating_add(1) > copied_from.saturating_add(cap) {
                let torn = (again.saturating_add(1) - cap - copied_from).min((notes.len() - from) as u64);
                notes.drain(from..from + (torn as usize));
                dropped = dropped.saturating_add(torn);
            }
            prune_notes_before(&mut notes, from, start, &mut quarter);
            moved = moved || notes.len() > from;
        }

        for &pos in &read {
            all = all && pos >= end;
        }
        if a.notes.is_some() || files.is_empty() {
            all = all && now >= end;
        }
        {
            let mut guard = lock_unpoisoned(&a.status);
            status.state.clone_from(&guard.state);
            if status.state == "waiting" && now > start {
                status.state = "recording".to_owned();
                guard.state.clone_from(&status.state);
            }
            guard.start = status.start;
            status.frames = if files.is_empty() {
                now.min(end).saturating_sub(start)
            } else {
                read.iter().copied().min().unwrap_or(start).saturating_sub(start)
            };
            let marked = notes.iter().filter(|n| n.size == 4 && n.frame < end).count() as u64;
            status.dropped_notes = dropped.saturating_add(marked);
            status.behind = behind;
            guard.frames = status.frames;
            guard.overruns.clone_from(&status.overruns);
            guard.dropped_notes = status.dropped_notes;
            guard.behind = behind;
        }
        let now_instant = Instant::now();
        if now_instant.duration_since(last_header) > Duration::from_secs(2) {
            last_header = now_instant;
            for w in &mut files {
                let flushed = w.write_header(sample_rate) && w.file.as_mut().is_some_and(|f| f.flush().is_ok());
                if !flushed && error.is_empty() {
                    error = "write failed".to_owned();
                }
            }
        }
        if (ended && all) || (abort && !moved) {
            break;
        }
        if !moved {
            thread::sleep(Duration::from_millis(10));
        }
    }

    for w in &mut files {
        if w.file.is_some() {
            if !w.write_header(sample_rate) && error.is_empty() {
                error = "write failed".to_owned();
            }
            if let Some(f) = w.file.take() {
                if f.sync_data().is_err() {
                    // Best effort; ignore sync_data error matching C++ fclose semantics.
                }
            }
        }
    }
    let end_raw = a.end.load(Ordering::SeqCst);
    let end = if end_raw == UNSET { start.saturating_add(status.frames) } else { end_raw }.max(start);
    notes.retain(|n| n.frame < end);
    let mut marked = 0_u64;
    for n in &mut notes {
        n.frame = n.frame.saturating_sub(start);
        if n.size == 4 {
            marked += 1;
        } else if n.size != 0 && first_note.is_none() {
            first_note = Some(n.frame);
        }
    }
    let q = if quarter != 0 { quarter } else { quarter_of(a.tempo) };
    notes.insert(0, Note { frame: 0, track: 0, size: 0, bytes: [(q >> 16) as u8, (q >> 8) as u8, q as u8] });
    if !a.tracks.is_empty() {
        let midi_file = status.files.last().cloned().unwrap_or_else(|| "Notes.mid".to_owned());
        if !write_midi(&a.folder.join(&midi_file), &a.tracks, &notes, sample_rate) && error.is_empty() {
            error = format!("cannot write {midi_file}");
        }
    }
    status.state = if error.is_empty() { "done".to_owned() } else { "failed".to_owned() };
    status.error = error;
    status.dropped_notes = dropped.saturating_add(marked);
    status.behind = false;
    write_sidecar(a, sample_rate, &status, first_note);
    *lock_unpoisoned(&a.status) = status;
}

/// Remove newly drained notes earlier than `start` in a single O(N) pass, keeping the latest
/// tempo meta-event (`size == 0`) seen before `start` and preserving relative order.
fn prune_notes_before(notes: &mut Vec<Note>, from: usize, start: u64, quarter: &mut u32) {
    let mut write = from;
    for read in from..notes.len() {
        let note = notes[read];
        if note.frame < start {
            if note.size == 0 {
                *quarter = (u32::from(note.bytes[0]) << 16) | (u32::from(note.bytes[1]) << 8) | u32::from(note.bytes[2]);
            }
        } else {
            notes[write] = note;
            write += 1;
        }
    }
    notes.truncate(write);
}

/// Read a 32-bit float WAV or RF64 file (any chunk order) safely without panicking on hostile input.
fn read_wav(path: &Path) -> Result<(Box<[f32]>, u32, f64), Error> {
    let fname = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let not_wav = || Error::Invalid(format!("not a WAV file: {fname}"));
    let mut file = File::open(path).map_err(|_| not_wav())?;
    let mut riff = [0_u8; 12];
    file.read_exact(&mut riff).map_err(|_| not_wav())?;
    let large = &riff[0..4] == b"RF64";
    if !(large || &riff[0..4] == b"RIFF") || &riff[8..12] != b"WAVE" {
        return Err(not_wav());
    }
    let mut format = 0_u16;
    let mut bits = 0_u16;
    let mut channels = 0_u32;
    let mut rate = 0.0_f64;
    let mut data_size = None; // RF64: ds64's, for a data chunk whose own size is u32::MAX
    let mut head = [0_u8; 8];
    while file.read_exact(&mut head).is_ok() {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let pad = u64::from(size & 1);
        if &head[0..4] == b"fmt " {
            if size < 16 {
                break;
            }
            let mut f = [0_u8; 16];
            if file.read_exact(&mut f).is_err() {
                break;
            }
            format = u16::from_le_bytes([f[0], f[1]]);
            channels = u32::from(u16::from_le_bytes([f[2], f[3]]));
            rate = f64::from(u32::from_le_bytes([f[4], f[5], f[6], f[7]]));
            bits = u16::from_le_bytes([f[14], f[15]]);
            let skip = u64::from(size - 16).saturating_add(pad);
            if file.seek(SeekFrom::Current(skip as i64)).is_err() {
                break;
            }
        } else if large && &head[0..4] == b"ds64" && size >= 28 {
            let mut d = [0_u8; 16];
            if file.read_exact(&mut d).is_err() || file.seek(SeekFrom::Current(i64::from(size - 16).saturating_add(pad as i64))).is_err() {
                break;
            }
            data_size = Some(u64::from_le_bytes([d[8], d[9], d[10], d[11], d[12], d[13], d[14], d[15]]));
        } else if &head[0..4] == b"data" {
            if format != 3 || bits != 32 || channels == 0 {
                return Err(Error::Invalid(format!("not a 32-bit float WAV: {fname}")));
            }
            let at = file.stream_position().map_err(|_| not_wav())?;
            let end = file.seek(SeekFrom::End(0)).map_err(|_| not_wav())?;
            let size = data_size.filter(|_| size == u32::MAX).unwrap_or(u64::from(size));
            let bytes = size.min(end.saturating_sub(at));
            if bytes > (1_u64 << 30) {
                return Err(Error::Invalid(format!("too long to play back here: {fname}")));
            }
            let ch = u64::from(channels);
            let sample_count = ((bytes / 4) / ch) * ch;
            let byte_len = sample_count.saturating_mul(4) as usize;
            file.seek(SeekFrom::Start(at)).map_err(|_| not_wav())?;
            let mut raw = vec![0_u8; byte_len];
            let mut read_total = 0;
            while read_total < raw.len() {
                match file.read(&mut raw[read_total..]) {
                    Ok(0) => break,
                    Ok(n) => read_total += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let actual_samples = (read_total / 4 / (channels as usize)) * (channels as usize);
            let mut samples = Vec::with_capacity(actual_samples);
            for chunk in raw[..actual_samples * 4].chunks_exact(4) {
                samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            return Ok((samples.into_boxed_slice(), channels, rate));
        } else {
            let skip = u64::from(size).saturating_add(pad);
            if file.seek(SeekFrom::Current(skip as i64)).is_err() {
                break;
            }
        }
    }
    Err(not_wav())
}

/// Control-thread recorder (`Recorder`).
pub struct Recorder {
    sample_rate: f64,
    max_frames: u32,
    ring_seconds: f64,
    retro_seconds: f64,
    reserve: u64,
    riff_limit: u64,
    disk_space: Option<fn(&Path) -> Option<u64>>,
    committed: AtomicU64,
    next_take: u32,
    recording: u32,
    retro: Set,
    player: Option<Arc<Player>>,
    live: Vec<LiveTake>,
    finished: Vec<Take>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recorder")
            .field("sample_rate", &self.sample_rate)
            .field("max_frames", &self.max_frames)
            .field("recording", &self.recording)
            .field("retro_seconds", &self.retro_seconds)
            .finish_non_exhaustive()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        for lt in &mut self.live {
            lt.active.abort.store(true, Ordering::SeqCst);
            if let Some(handle) = lt.writer.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Audio-thread half of [`Recorder`]. All methods are strictly lock-free and allocation-free.
pub struct RecorderAudio {
    shared: Arc<Shared>,
    max_frames: u32,
    block: *const Table,
    time: u64,
    tempo: f64,
    beat: f64,
    bar_beats: f64,
    playing: bool,
}

// SAFETY: `RecorderAudio` is moved to the single audio thread; `block` is only dereferenced on
// that thread while protected by `shared.in_use` and kept alive by `shared.tables`.
unsafe impl Send for RecorderAudio {}

impl Recorder {
    /// Creates a `(Recorder, RecorderAudio)` pair at `sample_rate` and `max_frames`.
    pub fn new(sample_rate: f64, max_frames: u32) -> (Self, RecorderAudio) {
        let shared = Arc::new(Shared::default());
        let audio = RecorderAudio {
            shared: Arc::clone(&shared),
            max_frames,
            block: std::ptr::null(),
            time: 0,
            tempo: 120.0,
            beat: 0.0,
            bar_beats: 4.0,
            playing: false,
        };
        let recorder = Self {
            sample_rate,
            max_frames,
            ring_seconds: 10.0,
            retro_seconds: 0.0,
            reserve: 64_u64 << 20,
            riff_limit: u64::from(u32::MAX),
            disk_space: None,
            committed: AtomicU64::new(0),
            next_take: 1,
            recording: 0,
            retro: Set::default(),
            player: None,
            live: Vec::new(),
            finished: Vec::new(),
            shared,
        };
        (recorder, audio)
    }

    fn clock(&self) -> Clock {
        let s = &*self.shared;
        loop {
            let seq = s.clock_sequence.load(Ordering::Acquire);
            if seq & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let c = Clock {
                time: s.clock_time.load(Ordering::Relaxed),
                end: s.clock_end.load(Ordering::Relaxed),
                tempo: f64::from_bits(s.clock_tempo.load(Ordering::Relaxed)),
                beat: f64::from_bits(s.clock_beat.load(Ordering::Relaxed)),
                bar_beats: f64::from_bits(s.clock_bar_beats.load(Ordering::Relaxed)),
                playing: s.clock_playing.load(Ordering::Relaxed),
            };
            fence(Ordering::Acquire);
            if s.clock_sequence.load(Ordering::Relaxed) == seq {
                return c;
            }
        }
    }

    /// The engine's timeline at the end of the last block.
    pub fn now(&self) -> u64 {
        self.shared.clock_end.load(Ordering::Acquire)
    }

    /// What [`set_retro`](Self::set_retro) would allocate.
    pub fn retro_bytes(seconds: f64, taps: &Taps, sample_rate: f64, max_frames: u32) -> u64 {
        if !seconds.is_finite() || seconds <= 0.0 || (taps.audio.is_empty() && taps.notes.is_empty()) {
            return 0;
        }
        let capacity = capacity_for(seconds, sample_rate, max_frames);
        let mut n = if taps.notes.is_empty() { 0 } else { Notes::bytes() };
        let stride = capacity.saturating_add(u64::from(max_frames));
        for t in &taps.audio {
            n = n.saturating_add(u64::from(t.channels).saturating_mul(stride).saturating_mul(4));
        }
        n
    }

    /// Arms the retroactive rings (RFC 0020).
    pub fn set_retro(&mut self, seconds: f64, taps: &Taps) -> Result<(), Error> {
        for lt in &self.live {
            if lt.active.done.load(Ordering::SeqCst) {
                continue;
            }
            let shares_notes = match (&lt.active.notes, &self.retro.notes) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
            let shares_audio = lt.active.rings.iter().any(|r| self.retro.rings.iter().any(|rr| Arc::ptr_eq(r, rr)));
            if shares_notes || shares_audio {
                return Err(Error::Busy("a take recording reads the retroactive rings".into()));
            }
        }
        for t in &taps.audio {
            if t.channels == 0 || t.channels > MAX_AUDIO_CHANNELS {
                return Err(Error::Invalid("a tap needs 1 to 256 channels".into()));
            }
        }
        self.arm_retro(seconds, taps)
    }

    fn arm_retro(&mut self, mut seconds: f64, taps: &Taps) -> Result<(), Error> {
        let mut next = Set::default();
        if seconds.is_finite() && seconds > 0.0 && (!taps.audio.is_empty() || !taps.notes.is_empty()) {
            let capacity = capacity_for(seconds, self.sample_rate, self.max_frames);
            for t in &taps.audio {
                next.rings.push(Ring::new(t.channels, capacity, self.max_frames)?);
            }
            if !taps.notes.is_empty() {
                next.notes = Some(Notes::new());
            }
            next.taps = taps.clone();
        } else {
            seconds = 0.0;
        }
        self.retro = next;
        self.retro_seconds = seconds;
        self.publish();
        self.recount();
        Ok(())
    }

    /// Updates retroactive tap sources after an edit.
    pub fn update_retro(&mut self, taps: &Taps) {
        if self.retro.rings.is_empty() && self.retro.notes.is_none() {
            return;
        }
        for (dst, src) in self.retro.taps.audio.iter_mut().zip(&taps.audio) {
            dst.sources.clone_from(&src.sources);
        }
        for (dst, src) in self.retro.taps.notes.iter_mut().zip(&taps.notes) {
            dst.nodes.clone_from(&src.nodes);
        }
        self.publish();
    }

    /// Changes the sample rate (with the audio thread stopped): stops recording and playback and
    /// restarts retroactive rings empty for the new rate.
    pub fn set_sample_rate(&mut self, rate: f64) {
        self.stop();
        let at = self.now();
        for lt in &self.live {
            if !lt.active.done.load(Ordering::SeqCst) && lt.active.end.load(Ordering::SeqCst) > at {
                lt.active.end.store(at, Ordering::SeqCst);
            }
        }
        let _ = self.play(0, None);
        self.sample_rate = rate;
        if self.retro_seconds > 0.0 {
            let taps = self.retro.taps.clone();
            let _ = self.arm_retro(self.retro_seconds, &taps);
        }
    }

    /// Starts a new take in `folder` and returns its take ID.
    pub fn start(&mut self, folder: &Path, taps: &Taps, description: &str, when: Start) -> Result<u32, Error> {
        if taps.audio.is_empty() && taps.notes.is_empty() {
            return Err(Error::Invalid("nothing to record".into()));
        }
        for t in &taps.audio {
            if t.channels == 0 || t.channels > MAX_AUDIO_CHANNELS {
                return Err(Error::Invalid("a tap needs 1 to 256 channels".into()));
            }
        }
        let c = self.clock();
        let now = c.end;
        let safe_tempo = if c.tempo.is_finite() { c.tempo.max(1.0) } else { 120.0 };
        let per_beat = 60.0 * self.sample_rate / safe_tempo;
        let mut start = now;
        match when.from {
            From::SecondsAgo => {
                let ago = round_nonneg_u64(when.seconds.max(0.0) * self.sample_rate);
                start = now.saturating_sub(ago);
            }
            From::NextBar | From::LastBar if c.playing => {
                let bar = if c.bar_beats.is_finite() && c.bar_beats > 0.0 { c.bar_beats } else { 4.0 };
                let beat = c.beat + (now.saturating_sub(c.time) as f64) / per_beat;
                let k = if when.from == From::NextBar { (beat / bar - 1e-9).ceil() } else { (beat / bar + 1e-9).floor() };
                let offset = ((k * bar - c.beat) * per_beat).round();
                let target = (c.time as f64) + offset;
                start = if target.is_finite() && target > 0.0 { target.min(u64::MAX as f64) as u64 } else { 0 };
            }
            _ => {}
        }
        let back = start < now;
        let ends = (back && !when.keep_going) || when.until != Until::Stop;
        if self.recording != 0 && !ends {
            return Err(Error::Busy("a take is already recording".into()));
        }
        let id = self.next_take;
        let beat = if c.playing { c.beat + ((start as f64) - (c.time as f64)) / per_beat } else { c.beat };
        let bar = if c.bar_beats.is_finite() && c.bar_beats > 0.0 { c.bar_beats } else { 4.0 };
        let length = match when.until {
            Until::Seconds => round_nonneg_u64(when.length.max(0.0) * self.sample_rate),
            Until::Bars => round_nonneg_u64(when.length.max(0.0) * bar * per_beat),
            Until::Stop => 0,
        };
        let capacity = capacity_for(self.ring_seconds, self.sample_rate, self.max_frames);
        let mut rings = Vec::with_capacity(taps.audio.len());
        let mut own = Set::default();
        let mut own_of = Vec::new();
        let mut fresh = false;
        for t in &taps.audio {
            if let Some(pos) = self.retro.taps.audio.iter().position(|rt| rt == t) {
                rings.push(Arc::clone(&self.retro.rings[pos]));
                continue;
            }
            if back {
                return Err(Error::Retro(format!("{} is not kept in the retroactive buffer", t.name)));
            }
            let r = Ring::new(t.channels, capacity, self.max_frames)?;
            own.rings.push(Arc::clone(&r));
            own.taps.audio.push(t.clone());
            own_of.push(rings.len());
            rings.push(r);
            fresh = true;
        }
        let notes = if taps.notes.is_empty() {
            None
        } else if let Some(retro_notes) = self.retro.notes.as_ref().filter(|_| taps.notes == self.retro.taps.notes) {
            Some(Arc::clone(retro_notes))
        } else if back {
            return Err(Error::Retro("those notes are not kept in the retroactive buffer".into()));
        } else {
            let n = Notes::new();
            own.notes = Some(Arc::clone(&n));
            own.taps.notes = taps.notes.clone();
            Some(n)
        };
        fs::create_dir_all(folder).map_err(|e| Error::Io(e.to_string()))?;
        let mut files: Vec<String> = Vec::new();
        let mut unique = |raw: &str, ext: &str| {
            let base = safe_name(raw);
            let mut file = format!("{base}{ext}");
            let mut n = 2_u32;
            while files.iter().any(|f| f == &file) {
                file = format!("{base} {n}{ext}");
                n += 1;
            }
            files.push(file);
        };
        let mut names = Vec::with_capacity(taps.audio.len());
        for t in &taps.audio {
            names.push(t.name.clone());
            unique(&t.name, ".wav");
        }
        let tracks: Vec<String> = taps.notes.iter().map(|t| t.name.clone()).collect();
        if !taps.notes.is_empty() {
            unique("Notes", ".mid");
        }
        let end_val = if back && !when.keep_going && when.until == Until::Stop { now } else { UNSET };
        let initial_state = if start > now {
            "waiting"
        } else if end_val != UNSET {
            "finishing"
        } else {
            "recording"
        };
        let status = Take {
            take: id,
            state: initial_state.to_owned(),
            folder: folder.to_string_lossy().into_owned(),
            error: String::new(),
            files,
            start,
            frames: 0,
            overruns: Vec::new(),
            dropped_notes: 0,
            sample_rate: self.sample_rate,
            behind: false,
            playing: false,
        };
        let fed = !own.rings.is_empty() || own.notes.is_some();
        let active = Arc::new(Active {
            id,
            folder: folder.to_path_buf(),
            description: description.to_owned(),
            names,
            tracks,
            rings,
            notes,
            fresh,
            back,
            length,
            start: AtomicU64::new(start),
            end: AtomicU64::new(end_val),
            settled: AtomicBool::new(false),
            tempo: c.tempo,
            beat,
            abort: AtomicBool::new(false),
            done: AtomicBool::new(false),
            status: Mutex::new(status),
        });
        let ctx = WriterContext {
            sample_rate: self.sample_rate,
            max_frames: self.max_frames,
            reserve: self.reserve,
            riff_limit: self.riff_limit,
            disk_space: self.disk_space,
            shared: Arc::clone(&self.shared),
        };
        let active_for_thread = Arc::clone(&active);
        let handle = thread::Builder::new()
            .name(format!("recorder-{id}"))
            .spawn(move || {
                writer_main(&active_for_thread, &ctx);
                active_for_thread.done.store(true, Ordering::SeqCst);
            })
            .map_err(|e| Error::Io(e.to_string()))?;
        self.live.push(LiveTake { active, own, own_of, fed, writer: Some(handle) });
        self.publish();
        self.recount();
        if !ends {
            self.recording = id;
        }
        self.next_take = self.next_take.wrapping_add(1);
        Ok(id)
    }

    /// Updates a live take's own tap sources after an edit.
    pub fn update(&mut self, take: u32, taps: &Taps) -> bool {
        let Some(lt) = self.live.iter_mut().find(|l| l.active.id == take) else { return false };
        if !lt.fed {
            return false;
        }
        for (j, &idx) in lt.own_of.iter().enumerate() {
            if let (Some(dst), Some(src)) = (lt.own.taps.audio.get_mut(j), taps.audio.get(idx)) {
                dst.sources.clone_from(&src.sources);
            }
        }
        if lt.own.notes.is_some() {
            for (dst, src) in lt.own.taps.notes.iter_mut().zip(&taps.notes) {
                dst.nodes.clone_from(&src.nodes);
            }
        }
        self.publish();
        true
    }

    /// Ends the currently recording take (the one with no end yet).
    pub fn stop(&mut self) {
        if self.recording == 0 {
            return;
        }
        let now = self.now();
        let Some(lt) = self.live.iter_mut().find(|l| l.active.id == self.recording) else { return };
        {
            let mut st = lock_unpoisoned(&lt.active.status);
            if st.state == "recording" || st.state == "waiting" {
                st.state = "finishing".to_owned();
            }
        }
        lt.active.end.store(now, Ordering::SeqCst);
        lt.fed = false;
        self.recording = 0;
        self.publish();
    }

    pub fn recording(&self) -> u32 {
        self.recording
    }

    /// Whether the take is still fed by taps of its own, which `update` would follow.
    pub fn fed(&self, take: u32) -> bool {
        self.live.iter().any(|l| l.active.id == take && l.fed)
    }

    pub fn takes(&self) -> Vec<Take> {
        let mut out = self.finished.clone();
        for lt in &self.live {
            out.push(lock_unpoisoned(&lt.active.status).clone());
        }
        out
    }

    pub fn forget(&mut self, take: u32) {
        self.finished.retain(|t| t.take != take);
    }

    /// Frees the rings of finished takes and any playback that ended.
    pub fn service(&mut self) {
        let mut changed = false;
        for lt in &mut self.live {
            if !lt.fed || !lt.active.settled.load(Ordering::Acquire) {
                continue;
            }
            let end = lt.active.end.load(Ordering::SeqCst);
            if end == UNSET {
                continue;
            }
            let mut full = self.shared.clock_end.load(Ordering::Acquire) >= end;
            for r in &lt.own.rings {
                full = full && r.written.load(Ordering::Acquire) >= end;
            }
            if !full {
                continue;
            }
            {
                let mut st = lock_unpoisoned(&lt.active.status);
                if st.state == "recording" {
                    st.state = "finishing".to_owned();
                }
            }
            lt.fed = false;
            changed = true;
        }
        if self.player.as_ref().is_some_and(|p| p.ended.load(Ordering::SeqCst)) {
            self.player = None;
            changed = true;
        }
        if changed {
            self.publish();
        }
        self.reclaim_tables();
        let before = self.live.len();
        let mut i = 0;
        while i < self.live.len() {
            if self.live[i].active.done.load(Ordering::SeqCst) && !self.live[i].fed {
                let mut lt = self.live.remove(i);
                if let Some(handle) = lt.writer.take() {
                    let _ = handle.join();
                }
                self.finished.push(lock_unpoisoned(&lt.active.status).clone());
            } else {
                i += 1;
            }
        }
        if self.live.len() != before || changed {
            self.recount();
        }
    }

    pub fn committed_bytes(&self) -> u64 {
        self.committed.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn set_ring_seconds(&mut self, seconds: f64) {
        self.ring_seconds = seconds;
    }

    pub fn retro_seconds(&self) -> f64 {
        self.retro_seconds
    }

    pub fn retro_committed(&self) -> u64 {
        Self::retro_bytes(self.retro_seconds, &self.retro.taps, self.sample_rate, self.max_frames)
    }

    #[cfg(test)]
    fn set_disk_reserve(&mut self, bytes: u64) {
        self.reserve = bytes;
    }

    /// For tests: the size past which a take's file is RF64, 4 GiB otherwise.
    pub fn set_riff_limit(&mut self, bytes: u64) {
        self.riff_limit = bytes;
    }

    /// Sets the function used by the writer thread to query available bytes on a directory's drive.
    pub fn set_disk_space_fn(&mut self, f: fn(&Path) -> Option<u64>) {
        self.disk_space = Some(f);
    }

    /// Stalls or releases the writer thread.
    #[cfg(test)]
    fn hold_writer(&self, hold: bool) {
        self.shared.hold.store(hold, Ordering::SeqCst);
    }

    /// Plays a take's WAV file into the outputs (after the taps). `play(0, None)` stops playback.
    pub fn play(&mut self, take: u32, wav: Option<&Path>) -> Result<(), Error> {
        if take == 0 {
            if self.player.is_some() {
                self.player = None;
                self.publish();
                self.recount();
            }
            return Ok(());
        }
        let path = wav.ok_or_else(|| Error::Invalid("no WAV file specified".into()))?;
        let (samples, channels, rate) = read_wav(path)?;
        let file_rate = rate.round() as i64;
        let engine_rate = self.sample_rate.round() as i64;
        if file_rate != engine_rate {
            return Err(Error::Invalid(format!("recorded at {file_rate} Hz; the engine runs at {engine_rate}")));
        }
        let frames = (samples.len() as u64) / u64::from(channels);
        self.player = Some(Arc::new(Player {
            take,
            channels,
            samples,
            frames,
            position: AtomicU64::new(0),
            ended: AtomicBool::new(false),
        }));
        self.publish();
        self.recount();
        Ok(())
    }

    pub fn playing(&self) -> u32 {
        match &self.player {
            Some(p) if !p.ended.load(Ordering::SeqCst) => p.take,
            _ => 0,
        }
    }

    fn recount(&self) {
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        let mut n = 0_u64;
        for r in &self.retro.rings {
            if seen.insert(Arc::as_ptr(r) as usize) {
                n = n.saturating_add(r.bytes());
            }
        }
        if let Some(nr) = &self.retro.notes {
            if seen.insert(Arc::as_ptr(nr) as usize) {
                n = n.saturating_add(Notes::bytes());
            }
        }
        for lt in &self.live {
            for r in &lt.active.rings {
                if seen.insert(Arc::as_ptr(r) as usize) {
                    n = n.saturating_add(r.bytes());
                }
            }
            if let Some(nr) = &lt.active.notes {
                if seen.insert(Arc::as_ptr(nr) as usize) {
                    n = n.saturating_add(Notes::bytes());
                }
            }
        }
        if let Some(p) = &self.player {
            n = n.saturating_add((p.samples.len() as u64).saturating_mul(4));
        }
        self.committed.store(n, Ordering::SeqCst);
    }

    fn publish(&self) {
        let mut t = Box::new(Table { audio: Vec::new(), notes: Vec::new(), player: self.player.clone() });
        let mut add = |s: &Set| {
            for (r, tap) in s.rings.iter().zip(&s.taps.audio) {
                t.audio.push(Feed { ring: Arc::clone(r), sources: tap.sources.clone() });
            }
            if let Some(nr) = &s.notes {
                t.notes.push(NoteFeed { ring: Arc::clone(nr), taps: s.taps.notes.clone() });
            }
        };
        add(&self.retro);
        for lt in &self.live {
            if lt.fed {
                add(&lt.own);
            }
        }
        let ptr = Box::into_raw(t);
        lock_unpoisoned(&self.shared.tables).push(Owned(ptr));
        self.shared.table.store(ptr, Ordering::SeqCst);
        self.reclaim_tables();
    }

    fn reclaim_tables(&self) {
        let now = self.shared.table.load(Ordering::SeqCst).cast_const();
        let used = self.shared.in_use.load(Ordering::SeqCst).cast_const();
        let mut tables = lock_unpoisoned(&self.shared.tables);
        tables.retain(|x| x.0.cast_const() == now || x.0.cast_const() == used);
    }
}

fn event_value(v: f64) -> u8 {
    if v.is_finite() { (v * 127.0).round().clamp(0.0, 127.0) as u8 } else { 0 }
}

impl RecorderAudio {
    /// Before the graph: `time` is the block's first sample on the engine's timeline.
    /// Real-time safe: allocates nothing and takes no locks.
    pub fn begin(&mut self, time: u64, transport: &clap_event_transport) {
        let s = &*self.shared;
        let t = loop {
            let ptr = s.table.load(Ordering::SeqCst);
            s.in_use.store(ptr, Ordering::SeqCst);
            if s.table.load(Ordering::SeqCst) == ptr {
                break ptr;
            }
        };
        self.block = t.cast_const();
        self.time = time;
        self.tempo = transport.tempo;
        self.beat = (transport.song_pos_beats as f64) / (CLAP_BEATTIME_FACTOR as f64);
        self.bar_beats = if transport.tsig_num != 0 {
            f64::from(transport.tsig_num) * 4.0 / f64::from(transport.tsig_denom.max(1))
        } else {
            4.0
        };
        self.playing = (transport.flags & CLAP_TRANSPORT_IS_PLAYING) != 0;
        if self.block.is_null() {
            return;
        }
        // SAFETY: `self.block` is pinned by `shared.in_use` and kept alive by `shared.tables`.
        let table = unsafe { &*self.block };
        let quarter = quarter_of(self.tempo);
        for f in &table.notes {
            let ring = &f.ring;
            if quarter == ring.quarter.load(Ordering::Relaxed) {
                continue;
            }
            ring.quarter.store(quarter, Ordering::Relaxed);
            ring.push(Note {
                frame: time,
                track: 0,
                size: 0,
                bytes: [(quarter >> 16) as u8, (quarter >> 8) as u8, quarter as u8],
            });
        }
    }

    fn record_note(&self, ring: &Notes, track: u16, event: &Event) {
        if event.space() != CORE_SPACE {
            return;
        }
        let mut n = Note { frame: self.time.wrapping_add(u64::from(event.time())), track, size: 0, bytes: [0; 3] };
        match event.kind() {
            NOTE_ON | NOTE_OFF => {
                let (_, _, channel, key) = event.address(NOTE_ID);
                if !(0..=127).contains(&key) {
                    n.size = 4;
                } else {
                    let on = event.kind() == NOTE_ON;
                    let ch = if channel < 0 { 0 } else { (channel & 15) as u8 };
                    let vel = event_value(event.f64_at(NOTE_VELOCITY));
                    n.size = 3;
                    n.bytes[0] = (if on { 0x90 } else { 0x80 }) | ch;
                    n.bytes[1] = key as u8;
                    n.bytes[2] = if on { vel.max(1) } else { vel };
                }
            }
            NOTE_EXPRESSION => {
                let expr_id = event.i32_at(EXPR_ID);
                let (_, _, channel, key) = event.address(EXPR_NOTE);
                if expr_id != PRESSURE || key > 127 {
                    n.size = 4;
                } else {
                    let ch = if channel < 0 { 0 } else { (channel & 15) as u8 };
                    let val = event_value(event.f64_at(EXPR_VALUE));
                    if key < 0 {
                        n.size = 2;
                        n.bytes[0] = 0xD0 | ch;
                        n.bytes[1] = val;
                    } else {
                        n.size = 3;
                        n.bytes[0] = 0xA0 | ch;
                        n.bytes[1] = key as u8;
                        n.bytes[2] = val;
                    }
                }
            }
            NOTE_CHOKE => n.size = 4,
            MIDI => {
                let (_, d) = event.midi_bytes();
                if d[0] < 0x80 || d[0] >= 0xF0 {
                    return;
                }
                let kind = d[0] & 0xF0;
                n.size = if kind == 0xC0 || kind == 0xD0 { 2 } else { 3 };
                n.bytes = d;
            }
            _ => return,
        }
        ring.push(n);
    }

    /// Records events entering the graph (`GRAPH_INPUT`).
    /// Real-time safe: allocates nothing and takes no locks.
    pub fn graph_events(&mut self, events: &[Event]) {
        self.events(GRAPH_INPUT, events, false);
    }

    /// After the graph: copies the audio taps (`inputs`: the graph's, which a `GRAPH_INPUT` tap records), then adds a playback to `outputs`.
    /// Real-time safe: allocates nothing and takes no locks.
    pub fn end(&mut self, graph: &GraphAudio, inputs: &[*const f32], outputs: &[*mut f32], frames: u32) {
        let frames = frames.min(self.max_frames);
        let frames_usize = frames as usize;
        let max_f = self.max_frames as usize;
        if !self.block.is_null() && frames > 0 {
            // SAFETY: `self.block` is pinned by `shared.in_use` and kept alive by `shared.tables`.
            let table = unsafe { &*self.block };
            for f in &table.audio {
                let ring = &f.ring;
                let ch = ring.channels as usize;
                // SAFETY: `ring.block` is accessed exclusively on the single audio thread inside `end`,
                // and every `Feed` in `table.audio` owns a distinct `Arc<Ring>`.
                let block = unsafe { &mut **ring.block.get() };
                for c in 0..ch {
                    block[c * max_f..c * max_f + frames_usize].fill(0.0);
                }
                for src in &f.sources {
                    if src.to >= ring.channels {
                        continue;
                    }
                    let from_slice: Option<&[f32]> = if src.node == GRAPH_OUTPUT {
                        outputs.get(src.channel as usize).copied().filter(|p| !p.is_null()).map(|p| {
                            // SAFETY: caller's output buffer has at least `frames` floats.
                            unsafe { std::slice::from_raw_parts(p, frames_usize) }
                        })
                    } else if src.node == GRAPH_INPUT {
                        inputs.get(src.channel as usize).copied().filter(|p| !p.is_null()).map(|p| {
                            // SAFETY: caller's input buffer has at least `frames` floats.
                            unsafe { std::slice::from_raw_parts(p, frames_usize) }
                        })
                    } else {
                        graph.audio_output(src.node, src.channel, frames)
                    };
                    let Some(from) = from_slice else { continue };
                    let to = &mut block[(src.to as usize) * max_f..(src.to as usize) * max_f + frames_usize];
                    if src.live[0] != 0 {
                        let mut start = 1.0_f32;
                        let mut end = 1.0_f32;
                        let (mut curves, mut count) = ([&[] as &[f32]; 4], 0);
                        for &slot in &src.live {
                            if let Some(curve) = graph.live_gain_curve(slot).filter(|c| c.len() >= frames_usize) {
                                curves[count] = curve;
                                count += 1;
                            } else if slot != 0 {
                                start *= graph.live_gain_from(slot);
                                end *= graph.live_gain_to(slot);
                            }
                        }
                        if count != 0 {
                            let step = (end - start) / (frames as f32);
                            for k in 0..frames_usize {
                                let g = curves[..count]
                                    .iter()
                                    .fold(src.gain * (start + step * ((k + 1) as f32)), |g, c| g * c.get(k).copied().unwrap_or(1.0));
                                to[k] += from[k] * g;
                            }
                        } else if start != end {
                            let step = (end - start) / (frames as f32);
                            for k in 0..frames_usize {
                                let g = src.gain * (start + step * ((k + 1) as f32));
                                to[k] += from[k] * g;
                            }
                        } else {
                            let g = src.gain * end;
                            for k in 0..frames_usize {
                                to[k] += from[k] * g;
                            }
                        }
                    } else {
                        for k in 0..frames_usize {
                            to[k] += from[k] * src.gain;
                        }
                    }
                }
                let cap = ring.capacity as usize;
                for k in 0..frames_usize {
                    let frame_base = ((self.time.wrapping_add(k as u64) as usize) % cap) * ch;
                    for c in 0..ch {
                        ring.data[frame_base + c].store(block[c * max_f + k].to_bits(), Ordering::Relaxed);
                    }
                }
                if ring.first.load(Ordering::Relaxed) == UNSET {
                    ring.first.store(self.time, Ordering::Relaxed);
                }
                ring.written.store(self.time.wrapping_add(u64::from(frames)), Ordering::Release);
            }
        }
        // Publish timeline and transport via seqlock after the rings.
        let s = &*self.shared;
        let seq = s.clock_sequence.load(Ordering::Relaxed);
        s.clock_sequence.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        s.clock_time.store(self.time, Ordering::Relaxed);
        s.clock_end.store(self.time.wrapping_add(u64::from(frames)), Ordering::Relaxed);
        s.clock_tempo.store(self.tempo.to_bits(), Ordering::Relaxed);
        s.clock_beat.store(self.beat.to_bits(), Ordering::Relaxed);
        s.clock_bar_beats.store(self.bar_beats.to_bits(), Ordering::Relaxed);
        s.clock_playing.store(self.playing, Ordering::Relaxed);
        s.clock_sequence.store(seq.wrapping_add(2), Ordering::Release);

        // Mix playback after the taps: heard, not recorded.
        if self.block.is_null() || frames == 0 {
            return;
        }
        // SAFETY: `self.block` is pinned by `shared.in_use`.
        let Some(player) = (unsafe { &*self.block }).player.as_ref() else { return };
        if player.ended.load(Ordering::Relaxed) {
            return;
        }
        let at = player.position.load(Ordering::Relaxed);
        let n = u64::from(frames).min(player.frames.saturating_sub(at)) as usize;
        let pch = player.channels as usize;
        for (o, &out_ptr) in outputs.iter().enumerate() {
            if out_ptr.is_null() {
                continue;
            }
            if pch > 1 && o >= pch {
                break;
            }
            let c = if pch == 1 { 0 } else { o };
            // SAFETY: caller's output buffer has at least `frames >= n` floats.
            let out = unsafe { std::slice::from_raw_parts_mut(out_ptr, n) };
            for (k, sample) in out.iter_mut().enumerate().take(n) {
                *sample += player.samples[((at as usize) + k) * pch + c];
            }
        }
        let next = at.saturating_add(n as u64);
        player.position.store(next, Ordering::Relaxed);
        if next >= player.frames {
            player.ended.store(true, Ordering::Release);
        }
    }
}

impl Listener for RecorderAudio {
    fn events(&mut self, node: u32, events: &[Event], emitted: bool) {
        if self.block.is_null() || events.is_empty() {
            return;
        }
        // SAFETY: `self.block` is pinned by `shared.in_use`.
        let table = unsafe { &*self.block };
        for f in &table.notes {
            for (t, tap) in f.taps.iter().enumerate() {
                if tap.emitted == emitted && tap.nodes.contains(&node) {
                    for e in events {
                        self.record_note(&f.ring, t as u16, e);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Graph;
    use std::sync::atomic::AtomicU64;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    /// A ring too large for memory refuses the take (the C++'s bad_alloc, record.start's "drive"), no panic or abort.
    #[test]
    fn a_ring_past_memory_is_refused() {
        let huge = (isize::MAX as u64) / 2;
        assert!(matches!(Ring::new(2, huge, 512), Err(Error::Io(m)) if m == "std::bad_alloc"));
    }

    fn temp_dir(label: &str) -> PathBuf {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("oscairn-recorder-test-{}-{}-{id}", std::process::id(), label));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn transport(tempo: f64, beat: f64, playing: bool) -> clap_event_transport {
        // SAFETY: `clap_event_transport` is a POD C struct.
        let mut t: clap_event_transport = unsafe { std::mem::zeroed() };
        t.tempo = tempo;
        t.song_pos_beats = (beat * (CLAP_BEATTIME_FACTOR as f64)).round() as i64;
        t.tsig_num = 4;
        t.tsig_denom = 4;
        if playing {
            t.flags = CLAP_TRANSPORT_IS_PLAYING;
        }
        t
    }

    fn wait_done(rec: &mut Recorder, take: u32) -> Take {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            rec.service();
            if let Some(t) = rec.takes().into_iter().find(|t| t.take == take) {
                if t.state == "done" || t.state == "failed" {
                    return t;
                }
            }
            assert!(Instant::now() < deadline, "timed out waiting for take {take}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn stereo_output_taps() -> Taps {
        Taps {
            audio: vec![AudioTap {
                name: "Main".into(),
                channels: 2,
                sources: vec![
                    Source { node: GRAPH_OUTPUT, channel: 0, to: 0, gain: 1.0, live: [0; 4] },
                    Source { node: GRAPH_OUTPUT, channel: 1, to: 1, gain: 1.0, live: [0; 4] },
                ],
            }],
            notes: vec![NoteTap { name: "Input".into(), nodes: vec![GRAPH_INPUT], emitted: false }],
        }
    }

    #[test]
    fn record_and_playback_roundtrip() {
        let dir = temp_dir("roundtrip");
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        let taps = stereo_output_taps();
        let tr = transport(120.0, 0.0, true);
        let take_dir = dir.join("take1");
        let id = rec.start(&take_dir, &taps, "Test", Start::default()).unwrap();
        assert_eq!(rec.recording(), id);
        assert!(rec.start(&dir.join("dup"), &taps, "Dup", Start::default()).is_err());

        for b in 0..4_u64 {
            let mut left = [0.25_f32; 128];
            let mut right = [-0.5_f32; 128];
            ra.begin(b * 128, &tr);
            if b == 0 {
                let ev = [Event::note(true, 60, 0.8, 10, 0, 0)];
                ra.graph_events(&ev);
            } else if b == 2 {
                let ev = [Event::note(false, 60, 0.0, 5, 0, 0)];
                ra.graph_events(&ev);
            }
            ra.end(&ga, &[], &[left.as_mut_ptr(), right.as_mut_ptr()], 128);
        }
        rec.stop();
        assert_eq!(rec.recording(), 0);
        let done = wait_done(&mut rec, id);
        assert_eq!(done.state, "done", "error: {}", done.error);
        assert_eq!(done.frames, 512);
        assert_eq!(done.files, vec!["Main.wav", "Notes.mid"]);
        assert!(take_dir.join("take.json").is_file());
        assert!(take_dir.join("Notes.mid").is_file());

        // Play back and verify samples are added to outputs.
        rec.play(id, Some(&take_dir.join("Main.wav"))).unwrap();
        assert_eq!(rec.playing(), id);
        let mut left = [0.1_f32; 128];
        let mut right = [0.1_f32; 128];
        ra.begin(512, &tr);
        ra.end(&ga, &[], &[left.as_mut_ptr(), right.as_mut_ptr()], 128);
        assert!((left[0] - 0.35).abs() < 1e-6);
        assert!((right[0] - (-0.4)).abs() < 1e-6);
        rec.play(0, None).unwrap();
        assert_eq!(rec.playing(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rt_paths_allocate_nothing() {
        let dir = temp_dir("rt-no-alloc");
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        let taps = stereo_output_taps();
        let tr = transport(120.0, 0.0, true);
        rec.set_retro(1.0, &taps).unwrap();
        let id = rec.start(&dir.join("t1"), &taps, "", Start::default()).unwrap();
        let mut left = [0.5_f32; 128];
        let mut right = [-0.25_f32; 128];
        let events = [Event::note(true, 64, 1.0, 0, 0, 0), Event::midi(0xB0, 64, 127, 0)];

        crate::tests::COUNTING.with(|c| c.set(true));
        let before = crate::tests::ALLOCATIONS.load(Ordering::Relaxed);
        for b in 0..8_u64 {
            ra.begin(b * 128, &tr);
            ra.graph_events(&events);
            ra.events(99, &events, true);
            ra.end(&ga, &[], &[left.as_mut_ptr(), right.as_mut_ptr()], 128);
        }
        let after = crate::tests::ALLOCATIONS.load(Ordering::Relaxed);
        crate::tests::COUNTING.with(|c| c.set(false));
        assert_eq!(after - before, 0, "audio thread allocated {} times", after - before);

        rec.stop();
        let _ = wait_done(&mut rec, id);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hostile_wav_rejected_without_panic() {
        let dir = temp_dir("hostile");
        let (_graph, _ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, _ra) = Recorder::new(48_000.0, 128);

        // Missing file
        assert!(matches!(rec.play(1, Some(&dir.join("nope.wav"))), Err(Error::Invalid(_))));
        // Empty file
        let empty = dir.join("empty.wav");
        fs::write(&empty, b"").unwrap();
        assert!(matches!(rec.play(1, Some(&empty)), Err(Error::Invalid(_))));
        // Huge chunk size (u32::MAX) — must not overflow or panic
        let huge = dir.join("huge.wav");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&36_u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVEJUNK");
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        fs::write(&huge, &bytes).unwrap();
        assert!(matches!(rec.play(1, Some(&huge)), Err(Error::Invalid(_))));
        // Wrong sample rate
        let wrong_rate = dir.join("44100.wav");
        let mut w = Wav { file: Some(File::create(&wrong_rate).unwrap()), channels: 1, frames: 0, riff_limit: u64::from(u32::MAX) };
        assert!(w.write_header(44_100.0));
        drop(w);
        assert!(matches!(rec.play(1, Some(&wrong_rate)), Err(Error::Invalid(m)) if m.contains("44100")));
        // Zero channels or >256 channels in start
        let bad = Taps { audio: vec![AudioTap { name: "x".into(), channels: 0, sources: vec![] }], notes: vec![] };
        assert!(matches!(rec.start(&dir.join("bad"), &bad, "", Start::default()), Err(Error::Invalid(_))));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retro_capture_and_concurrent_set_length() {
        let dir = temp_dir("retro");
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        let taps = stereo_output_taps();
        rec.set_retro(1.0, &taps).unwrap();
        let tr = transport(120.0, 0.0, true);
        let mut t = 0_u64;
        for _ in 0..8 {
            let mut l = [0.75_f32; 128];
            let mut r = [-0.75_f32; 128];
            ra.begin(t, &tr);
            ra.end(&ga, &[], &[l.as_mut_ptr(), r.as_mut_ptr()], 128);
            t += 128;
        }
        // Start an open-ended take
        let open = rec.start(&dir.join("open"), &taps, "Open", Start::default()).unwrap();
        // Beside it, capture the last 512 frames from the retroactive buffer
        let cap_when = Start { from: From::SecondsAgo, seconds: 512.0 / 48_000.0, until: Until::Stop, length: 0.0, keep_going: false };
        let cap = rec.start(&dir.join("cap"), &taps, "Cap", cap_when).unwrap();
        let done_cap = wait_done(&mut rec, cap);
        assert_eq!(done_cap.state, "done", "error: {}", done_cap.error);
        assert_eq!(done_cap.frames, 512);
        // Unheld tap in the past is rejected with Retro
        let other = Taps { audio: vec![AudioTap { name: "Other".into(), channels: 1, sources: vec![] }], notes: vec![] };
        assert!(matches!(rec.start(&dir.join("other"), &other, "", cap_when), Err(Error::Retro(_))));
        // Cannot change retro while live take reads it
        assert!(matches!(rec.set_retro(2.0, &taps), Err(Error::Busy(_))));

        rec.stop();
        let done_open = wait_done(&mut rec, open);
        assert_eq!(done_open.state, "done");
        // Verify playback of retro capture produces 0.75 / -0.75
        rec.play(cap, Some(&dir.join("cap").join("Main.wav"))).unwrap();
        let mut l = [0.0_f32; 128];
        let mut r = [0.0_f32; 128];
        ra.begin(t, &tr);
        ra.end(&ga, &[], &[l.as_mut_ptr(), r.as_mut_ptr()], 128);
        assert!((l[0] - 0.75).abs() < 1e-6);
        assert!((r[0] - (-0.75)).abs() < 1e-6);
        let _ = fs::remove_dir_all(&dir);
    }

    /// #875: past what a RIFF header holds (lowered here), the file goes on as RF64 and every frame is read back.
    #[test]
    fn a_take_past_the_riff_limit_is_rf64_and_reads_back_whole() {
        let dir = temp_dir("rf64");
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        let frames_at_limit = 1024_u64;
        rec.set_riff_limit(WAV_HEADER as u64 - 8 + frames_at_limit * 8);
        let tr = transport(120.0, 0.0, false);
        let signal = |frame: u64| (frame + 1) as f32 / 65_536.0;
        let mut t = 0_u64;
        for (blocks, magic) in [(8_u64, b"RIFF"), (9, b"RF64"), (100, b"RF64")] {
            let folder = dir.join(blocks.to_string());
            let id = rec.start(&folder, &stereo_output_taps(), "", Start::default()).unwrap();
            for b in 0..blocks {
                let mut l: [f32; 128] = std::array::from_fn(|i| signal(b * 128 + i as u64));
                let mut r = l.map(|v| -v);
                ra.begin(t, &tr);
                ra.end(&ga, &[], &[l.as_mut_ptr(), r.as_mut_ptr()], 128);
                t += 128;
            }
            rec.stop();
            let done = wait_done(&mut rec, id);
            assert_eq!((done.state.as_str(), done.frames), ("done", blocks * 128), "{}", done.error);
            let file = folder.join("Main.wav");
            let bytes = fs::read(&file).unwrap();
            assert_eq!(&bytes[..4], magic, "{blocks} blocks");
            assert_eq!(bytes.len(), WAV_HEADER + blocks as usize * 128 * 8);
            // What follows the audio is not audio: the header alone says where it ends.
            fs::OpenOptions::new().append(true).open(&file).and_then(|mut f| f.write_all(b"LIST\x08\0\0\0INFOmore")).unwrap();
            let (samples, channels, _) = read_wav(&file).unwrap();
            assert_eq!((samples.len() as u64, channels), (blocks * 128 * 2, 2));
            assert!((0..blocks * 128).all(|i| samples[i as usize * 2] == signal(i) && samples[i as usize * 2 + 1] == -signal(i)), "every frame");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// The header at the true limit and past it, with no 4 GiB written: a RIFF's sizes to the last frame they hold, then
    /// ds64's (EBU Tech 3306: RIFF size, data size, sample count).
    #[test]
    fn the_header_past_4_gib_has_the_64_bit_sizes() {
        let last = (u64::from(u32::MAX) - (WAV_HEADER as u64 - 8)) / 8;
        for (frames, large) in [(last, false), (last + 1, true), (48_000 * 3600 * 12, true)] {
            let h = Wav { file: None, channels: 2, frames, riff_limit: u64::from(u32::MAX) }.header(48_000.0);
            let short = |at: usize| u64::from(u32::from_le_bytes(h[at..at + 4].try_into().unwrap()));
            let long = |at: usize| u64::from_le_bytes(h[at..at + 8].try_into().unwrap());
            let sizes = [frames * 8 + 86, frames * 8, frames];
            assert_eq!((&h[..4], &h[12..16]), if large { (&b"RF64"[..], &b"ds64"[..]) } else { (&b"RIFF"[..], &b"JUNK"[..]) });
            if large {
                assert_eq!([long(20), long(28), long(36)], sizes);
                assert_eq!([short(4), short(90), short(82)], [u64::from(u32::MAX); 3]);
            } else {
                assert_eq!([short(4), short(90), short(82)], sizes);
            }
        }
    }

    #[test]
    fn hold_writer_records_overrun() {
        let dir = temp_dir("overrun");
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        rec.set_ring_seconds(0.0); // min capacity = 4 * max_frames = 512
        rec.hold_writer(true);
        let taps = Taps {
            audio: vec![AudioTap {
                name: "Main".into(),
                channels: 1,
                sources: vec![Source { node: GRAPH_OUTPUT, channel: 0, to: 0, gain: 1.0, live: [0; 4] }],
            }],
            notes: vec![],
        };
        let tr = transport(120.0, 0.0, false);
        let id = rec.start(&dir.join("ov"), &taps, "", Start::default()).unwrap();
        // Write 1024 frames (> 512 ring capacity) while writer is held
        let signal = |frame: u64| (frame + 1) as f32 / 4096.0; // each frame its own value, to see the file aligned
        for b in 0..8_u64 {
            let mut l: [f32; 128] = std::array::from_fn(|i| signal(b * 128 + i as u64));
            ra.begin(b * 128, &tr);
            ra.end(&ga, &[], &[l.as_mut_ptr()], 128);
            if b == 0 {
                // Give writer a moment to observe first frame and settle before lapping
                thread::sleep(Duration::from_millis(10));
            }
        }
        rec.stop();
        rec.hold_writer(false);
        let done = wait_done(&mut rec, id);
        assert_eq!(done.state, "done", "error: {}", done.error);
        assert_eq!(done.frames, 1024);
        // Exactly the range lost: a ring (512 frames), less the block the audio thread may be writing (recording.cpp).
        let lost = 1024 + 128 - 512;
        assert_eq!(done.overruns, [Overrun { start: 0, frames: lost }], "one overrun, the exact range lost");
        let (samples, channels, _) = read_wav(&dir.join("ov").join("Main.wav")).unwrap();
        assert_eq!((samples.len(), channels), (1024, 1), "the file keeps every frame's place");
        assert!(samples[..lost as usize].iter().all(|v| *v == 0.0), "the lost span is silence");
        assert!((lost as usize..1024).all(|i| samples[i] == signal(i as u64)), "after the overrun, the file is the signal, aligned");
        assert!(fs::read_to_string(dir.join("ov").join("take.json")).unwrap().contains(&format!("\"overruns\":[[0,{lost}]]")), "take.json lists the overrun");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_recorder_before_audio_is_safe() {
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        let taps = stereo_output_taps();
        rec.set_retro(0.1, &taps).unwrap();
        let tr = transport(120.0, 0.0, false);
        let mut l = [0.25_f32; 128];
        let mut r = [0.25_f32; 128];
        ra.begin(0, &tr);
        drop(rec);
        ra.end(&ga, &[], &[l.as_mut_ptr(), r.as_mut_ptr()], 128);
        ra.begin(128, &tr);
        ra.end(&ga, &[], &[l.as_mut_ptr(), r.as_mut_ptr()], 128);
    }

    #[test]
    fn disk_full_fails_take_cleanly() {
        let dir = temp_dir("diskfull");
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        rec.set_disk_reserve(1024);
        rec.set_disk_space_fn(|_| Some(512));
        let taps = Taps {
            audio: vec![AudioTap {
                name: "Main".into(),
                channels: 1,
                sources: vec![Source { node: GRAPH_OUTPUT, channel: 0, to: 0, gain: 1.0, live: [0; 4] }],
            }],
            notes: vec![],
        };
        let tr = transport(120.0, 0.0, false);
        let id = rec.start(&dir.join("full"), &taps, "", Start::default()).unwrap();
        let mut left = [0.5_f32; 128];
        ra.begin(0, &tr);
        ra.end(&ga, &[], &[left.as_mut_ptr()], 128);
        rec.stop();
        let done = wait_done(&mut rec, id);
        assert_eq!(done.state, "failed");
        assert_eq!(done.error, "diskFull");
        let (samples, _, _) = read_wav(&dir.join("full").join("Main.wav")).expect("its file is still a valid WAV");
        assert!(samples.is_empty(), "with no samples");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn six_eight_bar_alignment_uses_three_quarter_beats() {
        let dir = temp_dir("sixeight");
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        let taps = Taps {
            audio: vec![AudioTap {
                name: "Main".into(),
                channels: 1,
                sources: vec![Source { node: GRAPH_OUTPUT, channel: 0, to: 0, gain: 1.0, live: [0; 4] }],
            }],
            notes: vec![],
        };
        let mut tr = transport(120.0, 1.0, true);
        tr.tsig_num = 6;
        tr.tsig_denom = 8;
        let mut left = [0.25_f32; 128];
        ra.begin(0, &tr);
        ra.end(&ga, &[], &[left.as_mut_ptr()], 128);
        // At 120 BPM, 1 beat = 24,000 samples. In 6/8, 1 bar = 3.0 beats = 72,000 samples.
        // Currently at beat 1.0 (frame 0): NextBar is beat 3.0 (frame 48,000); 1 bar length = 72,000 frames.
        let when = Start { from: From::NextBar, until: Until::Bars, length: 1.0, ..Start::default() };
        let id = rec.start(&dir.join("bar"), &taps, "", when).unwrap();
        let takes = rec.takes();
        let take = takes.iter().find(|t| t.take == id).unwrap();
        assert_eq!(take.start, 48_000, "expected next 6/8 bar at frame 48,000 (beat 3.0), got {}", take.start);
        rec.stop();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_gain_without_graph_block_never_panics() {
        let (_graph, ga) = Graph::new(48_000.0, 128).unwrap();
        let (mut rec, mut ra) = Recorder::new(48_000.0, 128);
        let taps = Taps {
            audio: vec![AudioTap {
                name: "Main".into(),
                channels: 1,
                sources: vec![Source { node: GRAPH_OUTPUT, channel: 0, to: 0, gain: 1.0, live: [1, 0, 0, 0] }],
            }],
            notes: vec![],
        };
        rec.set_retro(0.1, &taps).unwrap();
        let tr = transport(120.0, 0.0, false);
        let mut left = [0.5_f32; 128];
        ra.begin(0, &tr);
        ra.end(&ga, &[], &[left.as_mut_ptr()], 128);
    }

    #[test]
    fn prune_notes_before_compacts_large_batch_in_order() {
        let mut notes = Vec::with_capacity(65_545);
        // Existing prefix before `from` must remain untouched.
        for i in 0..5_u64 {
            notes.push(Note { frame: i, track: 0, size: 3, bytes: [0x90, i as u8, 100] });
        }
        let from = notes.len();
        let start = 65_535_u64;
        for i in 0..65_540_u64 {
            if i == 10_000 {
                // Tempo meta-event before `start`: 500_000 us = 0x07A120
                notes.push(Note { frame: i, track: 0, size: 0, bytes: [0x07, 0xA1, 0x20] });
            } else if i == 65_534 {
                // Later tempo meta-event before `start`: 400_000 us = 0x061A80
                notes.push(Note { frame: i, track: 0, size: 0, bytes: [0x06, 0x1A, 0x80] });
            } else {
                notes.push(Note { frame: i, track: (i % 4) as u16, size: 3, bytes: [0x90, (i % 128) as u8, 64] });
            }
        }
        let mut quarter = 0_u32;
        let t0 = Instant::now();
        prune_notes_before(&mut notes, from, start, &mut quarter);
        let elapsed = t0.elapsed();
        assert!(elapsed < Duration::from_millis(500), "pruning 65,535 notes took {elapsed:?}");
        assert_eq!(quarter, 400_000);
        assert_eq!(notes.len(), from + 5);
        for i in 0..5_u64 {
            assert_eq!(notes[i as usize].frame, i);
        }
        for (offset, n) in notes[from..].iter().enumerate() {
            let expected_frame = start + offset as u64;
            assert_eq!(n.frame, expected_frame);
            assert_eq!(n.track, (expected_frame % 4) as u16);
            assert_eq!(n.bytes[1], (expected_frame % 128) as u8);
        }
    }
}
