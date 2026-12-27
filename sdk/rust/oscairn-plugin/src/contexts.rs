// SPDX-License-Identifier: MIT
//! Native sound contexts (`oscairn.sound-contexts` and `oscairn.sound-snapshots`, RFC 0005): several sounds prepared in
//! one instance, each MIDI channel playing one, switched without stopping the voices of the last.
//!
//! [`Contexts::new`] makes the two halves. [`Contexts`] is the main thread's: it prepares, selects and discards sounds
//! while blocks run, and never touches one that is playing. [`Playing`] is the audio thread's, kept in the plugin: it
//! takes the queued selections at a block's start ([`Playing::next_change`]), says which sound a channel plays, and
//! pins a sound for as long as a voice of it sounds. It neither locks, waits nor allocates. The plugin says how a
//! sound is built and read by implementing [`Sounds`], and returns it from [`crate::Plugin::sound_contexts`].
//!
//! Voices are the plugin's own: this is the slots, pins and queue of `sound-contexts-plugin.hpp`, not its note handling.
use crate::{Asset, PresetLocation, SoundParameter};
use clap_sys::id::CLAP_INVALID_ID;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const QUEUE: u32 = 32;
const ALL_CHANNELS: u32 = 0xff;
const CHOKE: u32 = 0xfe;

struct Slot<P> {
    patch: UnsafeCell<P>,
    id: AtomicU32,
    /// Queued selections of it and the channels that play it. Only the main thread, holding `Contexts::main`, can
    /// raise it from 0; at 0 the audio thread no longer writes the patch.
    claims: AtomicU32,
    /// Its sounding voices. A voice only starts in a claimed slot, so with `claims` 0 this only falls.
    voices: AtomicU32,
    selected: AtomicU32, // the channels playing it, for the host's telemetry
}

struct Main {
    next_id: u32,
    names: Box<[Option<String>]>, // Some: the slot is prepared
}

/// The main thread's half: the prepared sounds, each in a slot; slot 0 is the default sound, id 0.
pub struct Contexts<P> {
    slots: Box<[Slot<P>]>,
    queue: [AtomicU32; QUEUE as usize], // slot << 8 | channel, ALL_CHANNELS or CHOKE
    head: AtomicU32,
    tail: AtomicU32,
    main: Mutex<Main>,
}

// SAFETY: `slots[..].patch` is the only part not already Sync. The main side writes it only holding `main`, in a slot
// not prepared (so not claimed and without voices), and reads it only holding `main` with no claims; the audio half
// writes it only through `&mut Playing` in a slot a channel plays (claimed), and reads it only while claimed or voiced.
// Release on every unpin, and Acquire on every look at the pins, order those accesses.
unsafe impl<P: Send + Sync> Sync for Contexts<P> {}

/// The audio thread's half. There is one for each [`Contexts`], and every use of it goes through the plugin.
pub struct Playing<P> {
    shared: Arc<Contexts<P>>,
    selected: [usize; 16],
    voices: Box<[u32]>,
}

/// What a boundary between blocks brought, from [`Playing::next_change`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// `channel` (None: all of them) now plays `slot`.
    Selected { slot: usize, channel: Option<u8> },
    /// Fade out the voices of every retiring sound now (`oscairn.sound-snapshots`' choke_retiring), into
    /// [`crate::Block::ring_out`]'s fading pair when there is one.
    ChokeRetiring,
}

/// A sound in a [`Snapshot`].
#[derive(Clone, Debug, PartialEq)]
pub struct Sound<P> {
    pub name: String,
    pub patch: P,
}

/// Every sound of an instance (by slot) and the slot each channel plays: what a saved state holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot<P> {
    pub sounds: Vec<Option<Sound<P>>>,
    pub selection: [usize; 16],
}

fn name_ok(name: &str) -> bool {
    name.len() <= 63 && !name.contains('\0')
}

impl<P> Snapshot<P> {
    fn check(&self, capacity: usize) -> Result<u32, String> {
        let used = |slot: usize| self.sounds.get(slot).is_some_and(Option::is_some);
        if self.sounds.len() > capacity || !used(0) || !self.selection.iter().all(|&s| used(s)) {
            return Err("invalid snapshot".into());
        }
        if !self.sounds.iter().flatten().all(|s| name_ok(&s.name)) {
            return Err("invalid sound name".into());
        }
        Ok(self.sounds.iter().flatten().count() as u32)
    }
}

impl<P: Default> Contexts<P> {
    /// `capacity` slots (1 to 256, the most Oscairn takes), `default` in slot 0 and played by every channel.
    pub fn new(capacity: usize, default: P) -> (Arc<Contexts<P>>, Playing<P>) {
        let capacity = capacity.clamp(1, 256);
        let mut patches = std::iter::once(default).chain(std::iter::repeat_with(P::default));
        let slots: Box<[Slot<P>]> = (0..capacity)
            .map(|i| Slot {
                patch: UnsafeCell::new(patches.next().unwrap_or_default()),
                id: AtomicU32::new(0),
                claims: AtomicU32::new(if i == 0 { 16 } else { 0 }),
                voices: AtomicU32::new(0),
                selected: AtomicU32::new(if i == 0 { 0xffff } else { 0 }),
            })
            .collect();
        let names = (0..capacity).map(|i| (i == 0).then(|| "Default".to_owned())).collect();
        let shared = Arc::new(Contexts {
            slots,
            queue: [const { AtomicU32::new(0) }; QUEUE as usize],
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            main: Mutex::new(Main { next_id: 1, names }),
        });
        let playing = Playing { shared: shared.clone(), selected: [0; 16], voices: vec![0; capacity].into() };
        (shared, playing)
    }
    fn main(&self) -> MutexGuard<'_, Main> {
        self.main.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn slot_of(&self, main: &Main, id: u32) -> Option<usize> {
        (0..self.slots.len()).find(|&i| main.names[i].is_some() && self.slots[i].id.load(Relaxed) == id)
    }
    /// Puts `sound` in the free slot `slot` with a fresh id.
    fn publish(&self, main: &mut Main, slot: usize, sound: Sound<P>) -> u32 {
        let id = main.next_id;
        main.next_id += 1;
        // SAFETY: `main` is held and the slot is not prepared, so nothing else reaches its patch.
        unsafe { *self.slots[slot].patch.get() = sound.patch };
        self.slots[slot].id.store(id, Relaxed); // the audio thread sees it through the queue's Release
        main.names[slot] = Some(sound.name);
        id
    }
    /// Prepares a sound beside the playing ones; its id, or why not.
    pub fn prepare(&self, name: &str, patch: P) -> Result<u32, String> {
        if !name_ok(name) {
            return Err("invalid sound name".into());
        }
        let mut main = self.main();
        match main.names.iter().position(Option::is_none) {
            Some(slot) if main.next_id != CLAP_INVALID_ID => Ok(self.publish(&mut main, slot, Sound { name: name.into(), patch })),
            _ => Err("no free sound context".into()),
        }
    }
    /// Prepares every sound of a snapshot beside the playing ones, all or none; the id each channel would play.
    pub fn prepare_snapshot(&self, snapshot: Snapshot<P>) -> Result<[u32; 16], String> {
        let needed = snapshot.check(self.slots.len())?;
        let mut main = self.main();
        let free: Vec<usize> = (0..self.slots.len()).filter(|&i| main.names[i].is_none()).collect();
        if free.len() < needed as usize || needed > CLAP_INVALID_ID - main.next_id {
            return Err("no free sound contexts for the snapshot".into());
        }
        let mut ids = vec![0; snapshot.sounds.len()];
        let used = snapshot.sounds.into_iter().enumerate().filter_map(|(i, sound)| Some((i, sound?)));
        for ((i, sound), slot) in used.zip(free) {
            ids[i] = self.publish(&mut main, slot, sound);
        }
        Ok(snapshot.selection.map(|s| ids[s]))
    }
    fn push(&self, slot: usize, channel: u32) -> bool {
        let head = self.head.load(Relaxed); // written only under `main`, which every caller holds
        if head.wrapping_sub(self.tail.load(Acquire)) >= QUEUE {
            return false;
        }
        self.queue[(head % QUEUE) as usize].store((slot as u32) << 8 | channel, Relaxed);
        self.head.store(head.wrapping_add(1), Release);
        true
    }
    /// Queues a selection for the next block's start (None: every channel); false for an unknown id, a channel past
    /// 15 or a full queue.
    pub fn select(&self, id: u32, channel: Option<u8>) -> bool {
        let main = self.main();
        let Some(slot) = self.slot_of(&main, id).filter(|_| channel.is_none_or(|c| c < 16)) else { return false };
        // Pinned before the audio thread can see it, and given back if there is no room.
        self.slots[slot].claims.fetch_add(1, Relaxed);
        let queued = self.push(slot, channel.map_or(ALL_CHANNELS, u32::from));
        if !queued {
            self.slots[slot].claims.fetch_sub(1, Release);
        }
        queued
    }
    /// Queues [`Change::ChokeRetiring`]; false when the queue is full.
    pub fn choke_retiring(&self) -> bool {
        let _main = self.main();
        self.push(0, CHOKE)
    }
    /// Frees a sound; false for the default one, and while it is selected, queued or sounding.
    pub fn discard(&self, id: u32) -> bool {
        let mut main = self.main();
        let Some(slot) = self.slot_of(&main, id).filter(|_| id != 0) else { return false };
        let s = &self.slots[slot];
        if s.claims.load(Acquire) != 0 || s.voices.load(Acquire) != 0 {
            return false;
        }
        main.names[slot] = None;
        // SAFETY: `main` is held, and without claims or voices (checked above) the audio thread does not reach it.
        unsafe { *s.patch.get() = P::default() };
        true
    }
    /// Runs `f` on the patch of a sound no channel plays; None for a playing, queued or unknown one.
    pub fn with_unselected<R>(&self, id: u32, f: impl FnOnce(&P) -> R) -> Option<R> {
        let main = self.main();
        let slot = self.slot_of(&main, id)?;
        // SAFETY: `main` is held so it stays unclaimed, and the audio thread writes only the patches channels play.
        (self.slots[slot].claims.load(Acquire) == 0).then(|| f(unsafe { &*self.slots[slot].patch.get() }))
    }
    fn info(&self, slot: usize) -> Option<ContextInfo> {
        let main = self.main();
        let name = main.names.get(slot)?.clone()?;
        let s = &self.slots[slot];
        let (claims, voices) = (s.claims.load(Acquire), s.voices.load(Acquire));
        Some(ContextInfo { id: s.id.load(Relaxed), name, selected: s.selected.load(Relaxed), voices, idle: claims == 0 && voices == 0 })
    }
}

/// A slot as the host reads it.
#[doc(hidden)]
pub struct ContextInfo {
    pub id: u32,
    pub name: String,
    pub selected: u32,
    pub voices: u32,
    pub idle: bool,
}

impl<P: Default> Playing<P> {
    /// Whether a selection or choke is queued that `next_change` has not applied yet.
    pub fn changes_queued(&self) -> bool {
        self.shared.tail.load(Relaxed) != self.shared.head.load(Acquire)
    }
    /// Applies the next queued selection or choke, at a block's start before its events; None when all are applied.
    pub fn next_change(&mut self) -> Option<Change> {
        let Playing { shared, selected, .. } = self;
        let tail = shared.tail.load(Relaxed);
        if tail == shared.head.load(Acquire) {
            return None;
        }
        let entry = shared.queue[(tail % QUEUE) as usize].load(Relaxed);
        shared.tail.store(tail.wrapping_add(1), Release);
        let (slot, channel) = ((entry >> 8) as usize, entry & 0xff);
        if channel == CHOKE {
            return Some(Change::ChokeRetiring);
        }
        let next = &shared.slots[slot];
        for ch in (0..16).filter(|&ch| channel == ALL_CHANNELS || channel == ch as u32) {
            let old = std::mem::replace(&mut selected[ch], slot);
            if old != slot {
                next.claims.fetch_add(1, Relaxed);
                next.selected.fetch_or(1 << ch, Relaxed);
                shared.slots[old].selected.fetch_and(!(1 << ch), Relaxed);
                shared.slots[old].claims.fetch_sub(1, Release);
            }
        }
        next.claims.fetch_sub(1, Release); // the queue's own pin
        Some(Change::Selected { slot, channel: (channel != ALL_CHANNELS).then_some(channel as u8) })
    }
    /// The slot `channel` (0 to 15) plays.
    pub fn slot(&self, channel: usize) -> usize {
        self.selected[channel & 15]
    }
    /// A slot's context id, as the voice budget names it.
    pub fn id(&self, slot: usize) -> u32 {
        self.shared.slots.get(slot).map_or(0, |s| s.id.load(Relaxed))
    }
    pub fn is_selected(&self, slot: usize) -> bool {
        self.selected.contains(&slot)
    }
    /// The patch of a sound a channel plays or a voice sounds in; None otherwise.
    pub fn patch(&self, slot: usize) -> Option<&P> {
        let pinned = self.is_selected(slot) || self.voices.get(slot).is_some_and(|&n| n > 0);
        // SAFETY: pinned until `&mut self` unpins it, so the main side does not write it, and only `&mut self` does here.
        pinned.then(|| unsafe { &*self.shared.slots[slot].patch.get() })
    }
    /// The patch of a sound a channel plays, to change (a parameter event); None for any other.
    pub fn patch_mut(&mut self, slot: usize) -> Option<&mut P> {
        // SAFETY: claimed by a channel, so the main side neither reads nor writes it, and borrowed through `&mut self`.
        self.is_selected(slot).then(|| unsafe { &mut *self.shared.slots[slot].patch.get() })
    }
    /// A voice starts on `channel`: pins its sound until [`Playing::voice_ended`] with the slot this returns.
    pub fn voice_started(&mut self, channel: usize) -> usize {
        let slot = self.slot(channel);
        self.voices[slot] += 1;
        self.shared.slots[slot].voices.fetch_add(1, Relaxed);
        slot
    }
    /// A voice of `slot` ended; the voice reads nothing of its sound after this.
    pub fn voice_ended(&mut self, slot: usize) {
        if let Some(n) = self.voices.get_mut(slot).filter(|n| **n > 0) {
            *n -= 1;
            self.shared.slots[slot].voices.fetch_sub(1, Release);
        }
    }
    /// Every sound and what each channel plays, queued selections included: what [`crate::Plugin::save_state`] writes.
    /// `[main-thread, no block running]`, as the crate calls it. `f` gets each prepared slot, its name and patch;
    /// returns the slot of each channel.
    pub fn save(&self, mut f: impl FnMut(usize, &str, &P)) -> [usize; 16] {
        let main = self.shared.main();
        for (i, name) in main.names.iter().enumerate() {
            if let Some(name) = name {
                // SAFETY: prepared, and `main` is held, so the main side does not write it; `&self`, so nor does this half.
                f(i, name, unsafe { &*self.shared.slots[i].patch.get() });
            }
        }
        let mut selection = self.selected;
        let mut at = self.shared.tail.load(Relaxed);
        while at != self.shared.head.load(Relaxed) {
            let entry = self.shared.queue[(at % QUEUE) as usize].load(Relaxed);
            match entry & 0xff {
                CHOKE => {}
                ALL_CHANNELS => selection = [(entry >> 8) as usize; 16],
                ch => selection[ch as usize & 15] = (entry >> 8) as usize,
            }
            at = at.wrapping_add(1);
        }
        selection
    }
    /// The slot of a prepared sound, for [`crate::Plugin::save_sound`].
    pub fn find(&self, id: u32) -> Option<usize> {
        self.shared.slot_of(&self.shared.main(), id)
    }
    /// Replaces every sound (a state load): each gets a fresh id but the default, queued selections are dropped and
    /// every voice counts as ended, so end yours when this returns Ok. An invalid snapshot changes nothing.
    pub fn restore(&mut self, snapshot: Snapshot<P>) -> Result<(), String> {
        let needed = snapshot.check(self.voices.len())?;
        let shared = self.shared.clone();
        let mut main = shared.main();
        if needed - 1 > CLAP_INVALID_ID - main.next_id {
            return Err("no sound context ids left".into());
        }
        // Everything that runs the patch's own code (its default, its drop) comes before or after the replacing.
        let mut sounds = snapshot.sounds.into_iter();
        let mut patches: Vec<P> = Vec::with_capacity(shared.slots.len());
        let mut names: Vec<Option<String>> = Vec::with_capacity(shared.slots.len());
        for _ in 0..shared.slots.len() {
            let (name, patch) = sounds.next().flatten().map_or_else(|| (None, P::default()), |s| (Some(s.name), s.patch));
            names.push(name);
            patches.push(patch);
        }
        shared.tail.store(shared.head.load(Relaxed), Release);
        self.voices.fill(0);
        self.selected = snapshot.selection;
        for (i, (s, patch)) in shared.slots.iter().zip(&mut patches).enumerate() {
            // SAFETY: `&mut self` is the audio half and `main` is held, so nothing else reaches the patch.
            std::mem::swap(unsafe { &mut *s.patch.get() }, patch);
            if i > 0 && names[i].is_some() {
                s.id.store(main.next_id, Relaxed);
                main.next_id += 1;
            }
            let mask = (0..16).filter(|&ch| self.selected[ch] == i).fold(0, |m, ch| m | 1u32 << ch);
            s.selected.store(mask, Relaxed);
            s.voices.store(0, Relaxed);
            s.claims.store(mask.count_ones(), Release);
        }
        main.names = names.into();
        Ok(())
    }
}

/// How a plugin's sounds are built and read, for the host's calls on the main thread while blocks run. Return it from
/// [`crate::Plugin::sound_contexts`]; these may read files and allocate.
pub trait Sounds: Send + Sync + 'static {
    type Patch: Default + Send + Sync + 'static;
    fn contexts(&self) -> &Contexts<Self::Patch>;
    /// The plugin's defaults with `values` over them, or read from `text` (asset paths in it relative to `base`) when
    /// the plugin defines a text form. Refuse a parameter or a text it does not have, with the reason.
    fn build(&self, values: &[SoundParameter], text: Option<&str>, base: Option<&Asset>) -> Result<Self::Patch, String>;
    /// One of the presets the plugin lists ([`crate::Presets`]), with [`crate::Plugin::PRESET_CONTEXTS`].
    fn preset(&self, _location: PresetLocation, _key: Option<&str>) -> Result<Self::Patch, String> {
        Err("no such preset".into())
    }
    /// A whole saved state, as [`crate::Plugin::save_state`] writes it, with [`crate::Plugin::SOUND_SNAPSHOTS`].
    fn read_snapshot(&self, _bytes: &[u8]) -> Result<Snapshot<Self::Patch>, String> {
        Err("snapshots are not supported".into())
    }
    /// A patch's writable parameters, all of them; returns how many it wrote ([`crate::Plugin::SAVES_SOUNDS`]).
    fn values(&self, _patch: &Self::Patch, _out: &mut [SoundParameter]) -> usize {
        0
    }
}

/// [`Sounds`] without its patch type, as the crate calls it; every `Sounds` is one.
pub trait SoundContexts: Send + Sync {
    #[doc(hidden)]
    fn capacity(&self) -> usize;
    #[doc(hidden)]
    fn info(&self, slot: usize) -> Option<ContextInfo>;
    #[doc(hidden)]
    fn prepare(&self, name: &str, values: &[SoundParameter], text: Option<&str>, base: Option<&Asset>) -> Result<u32, String>;
    #[doc(hidden)]
    fn prepare_preset(&self, name: &str, location: PresetLocation, key: Option<&str>) -> Result<u32, String>;
    #[doc(hidden)]
    fn prepare_snapshot(&self, bytes: &[u8]) -> Result<[u32; 16], String>;
    #[doc(hidden)]
    fn select(&self, id: u32, channel: Option<u8>) -> bool;
    #[doc(hidden)]
    fn choke_retiring(&self) -> bool;
    #[doc(hidden)]
    fn discard(&self, id: u32) -> bool;
    #[doc(hidden)]
    fn sound_values(&self, id: u32, out: &mut [SoundParameter]) -> usize;
}

impl<T: Sounds> SoundContexts for T {
    fn capacity(&self) -> usize {
        self.contexts().slots.len()
    }
    fn info(&self, slot: usize) -> Option<ContextInfo> {
        self.contexts().info(slot)
    }
    fn prepare(&self, name: &str, values: &[SoundParameter], text: Option<&str>, base: Option<&Asset>) -> Result<u32, String> {
        self.contexts().prepare(name, self.build(values, text, base)?)
    }
    fn prepare_preset(&self, name: &str, location: PresetLocation, key: Option<&str>) -> Result<u32, String> {
        self.contexts().prepare(name, self.preset(location, key)?)
    }
    fn prepare_snapshot(&self, bytes: &[u8]) -> Result<[u32; 16], String> {
        self.contexts().prepare_snapshot(self.read_snapshot(bytes)?)
    }
    fn select(&self, id: u32, channel: Option<u8>) -> bool {
        self.contexts().select(id, channel)
    }
    fn choke_retiring(&self) -> bool {
        self.contexts().choke_retiring()
    }
    fn discard(&self, id: u32) -> bool {
        self.contexts().discard(id)
    }
    fn sound_values(&self, id: u32, out: &mut [SoundParameter]) -> usize {
        self.contexts().with_unselected(id, |patch| self.values(patch, out)).unwrap_or(0).min(out.len())
    }
}
