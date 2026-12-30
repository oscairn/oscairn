// SPDX-License-Identifier: AGPL-3.0-or-later
//! Virtual App audio input ports (#985 Slice 2): shared-memory lock-free SPSC ring buffers,
//! zero allocations and zero locks on the audio thread, hostile-input bounds enforced, and
//! direct-to-Main fallback with smooth 5 ms ramping when the Performance does not wire the port.

use crate::sys::{with_main_outputs, SharedMemory, SpscQueue};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::Arc;

/// First graph input port ID reserved for virtual App audio inputs (well above device port 0 and USB port 1).
pub const APP_AUDIO_PORT_BASE: u32 = 100;
/// Maximum simultaneous virtual App audio ports across all clients (16 stereo = 32 channels max).
pub const MAX_APP_AUDIO_SLOTS: usize = 16;
/// Maximum virtual App audio ports a single client connection may hold.
pub const MAX_APP_AUDIO_PER_CLIENT: usize = 8;
/// Default ring capacity in audio frames (~170 ms at 48 kHz).
pub const DEFAULT_CAPACITY_FRAMES: u32 = 8192;
/// Minimum allowed ring capacity in audio frames.
pub const MIN_CAPACITY_FRAMES: u32 = 256;
/// Maximum allowed ring capacity in audio frames.
pub const MAX_CAPACITY_FRAMES: u32 = 65536;
/// Fixed header size in bytes (three 64-byte cache lines: metadata, write_pos, read_pos).
pub const HEADER_BYTES: usize = 192;
/// Maximum allowed shared-memory file size in bytes (header + max stereo capacity).
pub const MAX_SHM_BYTES: usize = HEADER_BYTES + (MAX_CAPACITY_FRAMES as usize) * 2 * 4;
/// Header magic `"OSCA"` (`0x4F534341`).
pub const MAGIC: u32 = 0x4F53_4341;
/// Shared-memory header layout version.
pub const VERSION: u32 = 1;

static NEXT_SHM_SEQ: AtomicU64 = AtomicU64::new(1);

/// Process-wide monotonic sequence number for App audio SHM file names and port ownership tokens.
pub fn next_shm_seq() -> u64 {
    NEXT_SHM_SEQ.fetch_add(1, Relaxed)
}

// Byte offsets inside the 192-byte header.
const OFF_MAGIC: usize = 0;
const OFF_VERSION: usize = 4;
const OFF_CHANNELS: usize = 8;
const OFF_CAPACITY: usize = 12;
const OFF_SAMPLE_RATE: usize = 16;
const OFF_FLAGS: usize = 20;
const OFF_WRITE_POS: usize = 64;
const OFF_READ_POS: usize = 128;

/// Maximum sample magnitude accepted from an untrusted App; NaN, Inf, subnormals, or values beyond
/// this become 0.0 (matching USB audio's guard in `hosts/audio/rust/src/audio_host/usb.rs`).
const MAX_SAMPLE_ABS: f32 = 16.0;

#[inline]
fn sanitize(bits: u32) -> f32 {
    let s = f32::from_bits(bits);
    if s.is_normal() && s.abs() <= MAX_SAMPLE_ABS {
        s
    } else {
        0.0
    }
}

/// Shared-memory SPSC audio ring buffer for one virtual App audio input port.
pub struct AppAudioRing {
    shm: SharedMemory,
    channels: u32,
    capacity_frames: u32,
    sample_rate: u32,
}

impl AppAudioRing {
    /// Create a new shared-memory ring buffer at `path`.
    pub fn create(path: PathBuf, channels: u32, capacity_frames: u32, sample_rate: u32) -> Result<Self, String> {
        if !(1..=2).contains(&channels) {
            return Err("an app audio port takes 1 or 2 channels".into());
        }
        if !(MIN_CAPACITY_FRAMES..=MAX_CAPACITY_FRAMES).contains(&capacity_frames) || !capacity_frames.is_power_of_two() {
            return Err(format!("capacityFrames must be a power of 2 from {MIN_CAPACITY_FRAMES} to {MAX_CAPACITY_FRAMES}"));
        }
        if sample_rate == 0 {
            return Err("sample rate must be positive".into());
        }
        let sample_count = (capacity_frames as usize).checked_mul(channels as usize).ok_or("ring buffer size overflow")?;
        let data_bytes = sample_count.checked_mul(4).ok_or("ring buffer size overflow")?;
        let total_bytes = HEADER_BYTES.checked_add(data_bytes).ok_or("ring buffer size overflow")?;
        let shm = SharedMemory::create(path, total_bytes).map_err(|e| format!("could not create app audio shared memory: {e}"))?;
        let write_u32 = |off: usize, val: u32| -> Result<(), String> {
            shm.atomic_u32_at(off).ok_or("shared memory header out of bounds")?.store(val, Relaxed);
            Ok(())
        };
        write_u32(OFF_MAGIC, MAGIC)?;
        write_u32(OFF_VERSION, VERSION)?;
        write_u32(OFF_CHANNELS, channels)?;
        write_u32(OFF_CAPACITY, capacity_frames)?;
        write_u32(OFF_SAMPLE_RATE, sample_rate)?;
        write_u32(OFF_FLAGS, 0)?;
        shm.atomic_u64_at(OFF_WRITE_POS).ok_or("shared memory header out of bounds")?.store(0, Release);
        shm.atomic_u64_at(OFF_READ_POS).ok_or("shared memory header out of bounds")?.store(0, Release);
        Ok(AppAudioRing { shm, channels, capacity_frames, sample_rate })
    }

    /// Open an existing shared-memory ring buffer (used by Apps and tests).
    /// Note: file-backed `mmap` trusts that `play`-granted peers do not `ftruncate` an active
    /// mapping (which could raise `SIGBUS`); the engine creates the file `0600` (`O_EXCL`) and
    /// caps the mapped length to `MAX_SHM_BYTES` before mapping.
    pub fn open(path: &Path) -> Result<Self, String> {
        let shm = SharedMemory::open(path, HEADER_BYTES, MAX_SHM_BYTES).map_err(|e| format!("could not open app audio shared memory: {e}"))?;
        let read_u32 = |off: usize| -> Result<u32, String> { Ok(shm.atomic_u32_at(off).ok_or("shared memory header out of bounds")?.load(Acquire)) };
        if read_u32(OFF_MAGIC)? != MAGIC {
            return Err("invalid app audio shared memory magic".into());
        }
        if read_u32(OFF_VERSION)? != VERSION {
            return Err("unsupported app audio shared memory version".into());
        }
        let channels = read_u32(OFF_CHANNELS)?;
        let capacity_frames = read_u32(OFF_CAPACITY)?;
        let sample_rate = read_u32(OFF_SAMPLE_RATE)?;
        if !(1..=2).contains(&channels) {
            return Err("invalid app audio channel count".into());
        }
        if !(MIN_CAPACITY_FRAMES..=MAX_CAPACITY_FRAMES).contains(&capacity_frames) || !capacity_frames.is_power_of_two() {
            return Err("invalid app audio ring capacity".into());
        }
        if sample_rate == 0 {
            return Err("invalid app audio sample rate".into());
        }
        let needed = HEADER_BYTES
            .checked_add((capacity_frames as usize).checked_mul(channels as usize).and_then(|n| n.checked_mul(4)).ok_or("size overflow")?)
            .ok_or("size overflow")?;
        if shm.len() < needed {
            return Err("app audio shared memory truncated".into());
        }
        Ok(AppAudioRing { shm, channels, capacity_frames, sample_rate })
    }

    pub fn path(&self) -> &Path {
        self.shm.path()
    }

    pub fn channels(&self) -> u32 {
        self.channels
    }

    pub fn capacity_frames(&self) -> u32 {
        self.capacity_frames
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Producer side: write interleaved `f32` frames into the ring. Returns frames written.
    pub fn write_interleaved(&self, samples: &[f32]) -> usize {
        let ch = self.channels as usize;
        if ch == 0 {
            return 0;
        }
        let frames = samples.len() / ch;
        if frames == 0 {
            return 0;
        }
        let cap = self.capacity_frames as u64;
        let mask = cap - 1;
        let (Some(w_atom), Some(r_atom), Some(data)) = (
            self.shm.atomic_u64_at(OFF_WRITE_POS),
            self.shm.atomic_u64_at(OFF_READ_POS),
            self.shm.atomic_u32_slice_at(HEADER_BYTES, self.capacity_frames as usize * ch),
        ) else {
            return 0;
        };
        let write_pos = w_atom.load(Relaxed);
        let read_pos = r_atom.load(Acquire);
        let used = write_pos.wrapping_sub(read_pos);
        if used >= cap {
            return 0;
        }
        let free = (cap - used) as usize;
        let to_write = frames.min(free);
        for i in 0..to_write {
            let slot = ((write_pos.wrapping_add(i as u64)) & mask) as usize;
            for c in 0..ch {
                if let (Some(dst), Some(&val)) = (data.get(slot * ch + c), samples.get(i * ch + c)) {
                    dst.store(val.to_bits(), Relaxed);
                }
            }
        }
        w_atom.store(write_pos.wrapping_add(to_write as u64), Release);
        to_write
    }

    /// Test helper: directly set `write_pos` to simulate a hostile/corrupted producer.
    pub fn set_write_pos_raw(&self, pos: u64) {
        if let Some(w) = self.shm.atomic_u64_at(OFF_WRITE_POS) {
            w.store(pos, Release);
        }
    }

    /// Consumer side (AUDIO THREAD): read up to `frames` deinterleaved into `left` and `right`.
    /// Allocates nothing, takes no locks, sanitizes every sample, and resets cleanly on corrupted indices.
    pub fn read_deinterleaved(&self, left: &mut [f32], right: &mut [f32], frames: usize) -> usize {
        let frames = frames.min(left.len()).min(right.len());
        if frames == 0 {
            return 0;
        }
        let ch = self.channels as usize;
        let cap = self.capacity_frames as u64;
        let mask = cap - 1;
        let (Some(w_atom), Some(r_atom), Some(data)) = (
            self.shm.atomic_u64_at(OFF_WRITE_POS),
            self.shm.atomic_u64_at(OFF_READ_POS),
            self.shm.atomic_u32_slice_at(HEADER_BYTES, self.capacity_frames as usize * ch),
        ) else {
            if let Some(l) = left.get_mut(..frames) {
                l.fill(0.0);
            }
            if let Some(r) = right.get_mut(..frames) {
                r.fill(0.0);
            }
            return 0;
        };
        let write_pos = w_atom.load(Acquire);
        let read_pos = r_atom.load(Relaxed);
        let avail = write_pos.wrapping_sub(read_pos);
        // Hostile or overrun producer index: snap to current write_pos and output silence.
        if avail > cap {
            r_atom.store(write_pos, Release);
            if let Some(l) = left.get_mut(..frames) {
                l.fill(0.0);
            }
            if let Some(r) = right.get_mut(..frames) {
                r.fill(0.0);
            }
            return 0;
        }
        let to_read = (avail as usize).min(frames);
        for i in 0..to_read {
            let slot = ((read_pos.wrapping_add(i as u64)) & mask) as usize;
            if ch == 2 {
                let l = data.get(slot * 2).map_or(0.0, |a| sanitize(a.load(Relaxed)));
                let r = data.get(slot * 2 + 1).map_or(0.0, |a| sanitize(a.load(Relaxed)));
                if let Some(dst) = left.get_mut(i) {
                    *dst = l;
                }
                if let Some(dst) = right.get_mut(i) {
                    *dst = r;
                }
            } else {
                let m = data.get(slot).map_or(0.0, |a| sanitize(a.load(Relaxed)));
                if let Some(dst) = left.get_mut(i) {
                    *dst = m;
                }
                if let Some(dst) = right.get_mut(i) {
                    *dst = m;
                }
            }
        }
        if to_read < frames {
            if let Some(l) = left.get_mut(to_read..frames) {
                l.fill(0.0);
            }
            if let Some(r) = right.get_mut(to_read..frames) {
                r.fill(0.0);
            }
        }
        if to_read > 0 {
            r_atom.store(read_pos.wrapping_add(to_read as u64), Release);
        }
        to_read
    }
}

/// Control-to-audio command for registering or clearing a virtual App audio slot.
pub(crate) struct SlotCommand {
    pub slot: usize,
    pub ring: Option<Arc<AppAudioRing>>,
    pub generation: u64,
}

/// State shared between `Session` (control thread) and `SessionAudio` (audio thread).
pub(crate) struct AppAudioShared {
    pub levels: [AtomicU32; MAX_APP_AUDIO_SLOTS],
    pub mutes: [AtomicBool; MAX_APP_AUDIO_SLOTS],
    pub commands: SpscQueue<SlotCommand, 64>,
    pub ack: AtomicU64,
}

impl AppAudioShared {
    pub fn new() -> Self {
        AppAudioShared {
            levels: std::array::from_fn(|_| AtomicU32::new(1.0f32.to_bits())),
            mutes: std::array::from_fn(|_| AtomicBool::new(false)),
            commands: SpscQueue::new(),
            ack: AtomicU64::new(0),
        }
    }
}

/// Audio-thread state for one App audio slot (pre-allocated at startup; zero RT allocations).
struct SlotState {
    ring: Option<Arc<AppAudioRing>>,
    out: [Vec<f32>; 2],
    direct: f32,
    level: f32,
    was_active: bool,
}

/// Audio-thread manager for all virtual App audio input slots.
pub(crate) struct AppAudioPlayer {
    slots: [SlotState; MAX_APP_AUDIO_SLOTS],
    max_frames: usize,
}

impl AppAudioPlayer {
    pub fn new(max_frames: u32) -> Self {
        let max_frames = max_frames as usize;
        AppAudioPlayer {
            slots: std::array::from_fn(|_| SlotState {
                ring: None,
                out: [vec![0.0; max_frames], vec![0.0; max_frames]],
                direct: 1.0,
                level: 1.0,
                was_active: false,
            }),
            max_frames,
        }
    }

    /// Drain pending register/unregister commands from the control thread (lock-free, no allocation).
    /// Note: the control thread keeps a clone of every retired `Arc<AppAudioRing>` until `ack >= generation`,
    /// so dropping `slot.ring` here only decrements the refcount from >=2 and never runs `munmap`/`unlink` on RT.
    pub fn drain_commands(&mut self, shared: &AppAudioShared) {
        let mut latest_gen = None;
        while let Some(cmd) = shared.commands.pop() {
            if let Some(slot) = self.slots.get_mut(cmd.slot) {
                let is_new = cmd.ring.is_some();
                slot.ring = cmd.ring;
                if is_new {
                    slot.direct = 1.0;
                    let target_level = if shared.mutes.get(cmd.slot).is_some_and(|m| m.load(Relaxed)) {
                        0.0
                    } else {
                        shared.levels.get(cmd.slot).map_or(1.0, |l| f32::from_bits(l.load(Relaxed)).clamp(0.0, 1.0))
                    };
                    slot.level = target_level;
                }
            }
            latest_gen = Some(cmd.generation);
        }
        if let Some(g) = latest_gen {
            shared.ack.store(g, Release);
        }
    }

    /// Read this block's samples from every active App audio ring into its pre-allocated buffers.
    pub fn read_all(&mut self, frames: usize) {
        let frames = frames.min(self.max_frames);
        for slot in &mut self.slots {
            if let Some(ring) = &slot.ring {
                let [left, right] = &mut slot.out;
                ring.read_deinterleaved(left, right, frames);
                slot.was_active = true;
            } else if slot.was_active {
                for ch in &mut slot.out {
                    if let Some(buf) = ch.get_mut(..frames) {
                        buf.fill(0.0);
                    }
                }
                slot.was_active = false;
            }
        }
    }

    /// Channel pointer for `port_id` and channel `ch` (0 or 1), if in range.
    pub fn channel_ptr(&self, port_id: u32, ch: usize) -> Option<*const f32> {
        let idx = usize::try_from(port_id.checked_sub(APP_AUDIO_PORT_BASE)?).ok()?;
        let slot = self.slots.get(idx)?;
        let buf = slot.out.get(ch)?;
        Some(buf.as_ptr())
    }

    /// Direct-to-Main fallback: mix every active App audio port whose port ID is NOT routed in the
    /// current Performance (`!is_heard(port_id)`) directly into Main Output (channels 0..2), with
    /// per-app level/mute and smooth 5 ms ramping on routing handoff or level/mute changes.
    pub fn mix_direct(&mut self, outputs: &[*mut f32], frames: usize, rate: f64, shared: &AppAudioShared, is_heard: impl Fn(u32) -> bool) {
        let frames = frames.min(self.max_frames);
        if frames == 0 || outputs.is_empty() {
            return;
        }
        let by = (0.005 * rate.max(1.0)).recip() as f32;
        with_main_outputs(outputs, frames, |outs| {
            let mono = outs.len() == 1;
            for (i, slot) in self.slots.iter_mut().enumerate() {
                if slot.ring.is_none() {
                    continue;
                }
                let port_id = APP_AUDIO_PORT_BASE + i as u32;
                let heard = is_heard(port_id);
                let muted = shared.mutes.get(i).is_some_and(|m| m.load(Relaxed));
                let raw_level = shared.levels.get(i).map_or(1.0, |l| f32::from_bits(l.load(Relaxed)));
                let target_level = if muted || !raw_level.is_finite() { 0.0 } else { raw_level.clamp(0.0, 1.0) };
                let from_direct = slot.direct;
                let from_level = slot.level;
                let direct_at = |k: usize| (from_direct + if heard { -by } else { by } * k as f32).clamp(0.0, 1.0);
                let level_at = |k: usize| {
                    if target_level > from_level {
                        (from_level + by * k as f32).min(target_level)
                    } else {
                        (from_level - by * k as f32).max(target_level)
                    }
                };
                slot.direct = direct_at(frames);
                slot.level = level_at(frames);
                if (from_direct > 0.0 || slot.direct > 0.0) && (from_level > 0.0 || target_level > 0.0) {
                    let [left, right] = &slot.out;
                    for (c, out) in outs.iter_mut().enumerate() {
                        for (k, (dst, (&l, &r))) in out.iter_mut().zip(left.iter().zip(right.iter())).enumerate() {
                            let sample = if mono { 0.5 * (l + r) } else if c == 0 { l } else { r };
                            *dst += direct_at(k + 1) * level_at(k + 1) * sample;
                        }
                    }
                }
            }
        });
    }
}

/// Public metadata for a registered virtual App audio input port.
#[derive(Clone, Debug)]
pub struct AppAudioInfo {
    pub port: u32,
    pub seq: u64,
    pub name: String,
    pub channels: u32,
    pub capacity_frames: u32,
    pub sample_rate: u32,
    pub shm_path: PathBuf,
    pub level: f32,
    pub mute: bool,
}
