// SPDX-License-Identifier: MIT
//! Native sound contexts through the tables a host reads: a small instrument whose sounds are one level each.
// Every unsafe call here: a table the header gives for its id, on a live plugin, with strings, streams and out values
// of our own that live through the call.
#![allow(clippy::undocumented_unsafe_blocks)]
use oscairn_plugin::clap_sys::audio_buffer::clap_audio_buffer;
use oscairn_plugin::clap_sys::id::CLAP_INVALID_ID;
use oscairn_plugin::clap_sys::stream::{clap_istream, clap_ostream};
use oscairn_plugin::contexts::{Change, Contexts, Playing, Snapshot, Sound, SoundContexts, Sounds};
use oscairn_plugin::testing::{Harness, Send};
use oscairn_plugin::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::Arc;
use std::time::Instant;

/// Counts the allocations and frees this thread makes while `COUNTING` is set.
struct Counting;
thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static TOUCHED: Cell<u32> = const { Cell::new(0) };
}
fn touch() {
    if COUNTING.with(Cell::get) {
        TOUCHED.with(|n| n.set(n.get() + 1));
    }
}
// SAFETY: System's allocator, with a thread-local count beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        touch();
        // SAFETY: the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        touch();
        // SAFETY: the caller's, from alloc.
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const LEVEL: u32 = 1;

/// A sound: its level, held twice, so one read while another thread writes it shows.
#[derive(Clone, Debug, PartialEq)]
struct Patch(Vec<f64>);
impl Default for Patch {
    fn default() -> Self {
        Patch(vec![1.0; 2])
    }
}

struct Levels(Arc<Contexts<Patch>>);
impl Sounds for Levels {
    type Patch = Patch;
    fn contexts(&self) -> &Contexts<Patch> {
        &self.0
    }
    fn build(&self, values: &[SoundParameter], text: Option<&str>, base: Option<&Asset>) -> Result<Patch, String> {
        let mut level = text.map_or(Ok(1.0), str::parse).map_err(|_| "line 1: not a level")?;
        for v in values {
            if v.id != LEVEL {
                return Err("unknown parameter".into());
            }
            level = v.value;
        }
        if base.is_some_and(|b| b.library != "lib") {
            return Err("no such library".into());
        }
        Ok(Patch(vec![level; 2]))
    }
    fn preset(&self, _: PresetLocation, key: Option<&str>) -> Result<Patch, String> {
        key.filter(|&k| k == "quiet").map(|_| Patch(vec![0.25; 2])).ok_or("no such preset".into())
    }
    fn read_snapshot(&self, bytes: &[u8]) -> Result<Snapshot<Patch>, String> {
        read(bytes)
    }
    fn values(&self, patch: &Patch, out: &mut [SoundParameter]) -> usize {
        out[0] = SoundParameter { id: LEVEL, value: patch.0[0] };
        1
    }
}

/// "slot name level\n"... then "=" and the sixteen slots.
fn read(bytes: &[u8]) -> Result<Snapshot<Patch>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "not text")?;
    let (sounds, selection) = text.split_once('=').ok_or("no selection")?;
    let mut s = Snapshot { sounds: Vec::new(), selection: [0; 16] };
    for line in sounds.lines() {
        let [slot, name, level] = line.split(' ').collect::<Vec<_>>()[..] else { return Err("bad line".into()) };
        let (slot, level): (usize, f64) = (slot.parse().map_err(|_| "bad slot")?, level.parse().map_err(|_| "bad level")?);
        s.sounds.resize_with(s.sounds.len().max(slot.min(99) + 1), || None);
        *s.sounds.get_mut(slot).ok_or("bad slot")? = Some(Sound { name: name.into(), patch: Patch(vec![level; 2]) });
    }
    for (to, slot) in s.selection.iter_mut().zip(selection.split(' ')) {
        *to = slot.parse().map_err(|_| "bad selection")?;
    }
    Ok(s)
}

struct Synth {
    sounds: Arc<Levels>,
    playing: Playing<Patch>,
    voices: Vec<Option<(Note, usize, bool)>>, // the note, its slot, fading
}

impl Plugin for Synth {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.sounds", name: c"Sounds", ..Descriptor::DEFAULT };
    const PARAMS: &'static [Param] = &[Param::new(LEVEL, "Level", 0.0, 4.0, 1.0)];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const SOUND_CONTEXTS: bool = true;
    const PRESET_CONTEXTS: bool = true;
    const SOUND_SNAPSHOTS: bool = true;
    const RING_OUT: bool = true;
    const SAVES_SOUNDS: bool = true;

    fn new(_: Host) -> Self {
        let (contexts, playing) = Contexts::new(4, Patch::default());
        Synth { sounds: Arc::new(Levels(contexts)), playing, voices: vec![None; 8] }
    }
    fn sound_contexts(&self) -> Option<Arc<dyn SoundContexts>> {
        Some(self.sounds.clone())
    }
    fn begin_block(&mut self, _: &mut Block) {
        while let Some(change) = self.playing.next_change() {
            if change == Change::ChokeRetiring {
                for (_, slot, fading) in self.voices.iter_mut().flatten() {
                    *fading |= !self.playing.is_selected(*slot);
                }
            }
        }
    }
    fn event(&mut self, e: &Event, _: &mut Block) {
        match *e {
            Event::NoteOn { note, .. } => {
                if let Some(v) = self.voices.iter_mut().find(|v| v.is_none()) {
                    *v = Some((note, self.playing.voice_started(note.channel as usize), false));
                }
            }
            Event::NoteOff { note, .. } => {
                for v in &mut self.voices {
                    if let Some((_, slot, _)) = v.take_if(|v| v.0.key == note.key) {
                        self.playing.voice_ended(slot);
                    }
                }
            }
            Event::Param { id: LEVEL, value, .. } => {
                let slot = self.playing.slot(0);
                if let Some(p) = self.playing.patch_mut(slot) {
                    p.0.fill(value);
                }
            }
            _ => {}
        }
    }
    fn render(&mut self, block: &mut Block) {
        for (_, slot, fading) in self.voices.iter().flatten() {
            let level = self.playing.patch(*slot).unwrap().0[0] as f32;
            let retiring = !self.playing.is_selected(*slot);
            let pair = if retiring { block.ring_out(*fading) } else { None };
            for x in pair.into_iter().flatten().flatten() {
                *x += level;
            }
            if !(retiring && block.ring_out(*fading).is_some()) {
                block.outputs::<2>(0).unwrap().into_iter().flatten().for_each(|x| *x += level);
            }
        }
    }
    fn save_state(&self, _: &Params, out: &mut Vec<u8>) -> bool {
        let selection = self.playing.save(|slot, name, p| out.extend(format!("{slot} {name} {}\n", p.0[0]).bytes()));
        out.extend(format!("={}", selection.map(|s| s.to_string()).join(" ")).bytes());
        true
    }
    fn load_foreign(&mut self, bytes: &[u8], _: &Params) -> Result<(), String> {
        self.playing.restore(read(bytes)?)?;
        self.voices.fill(None);
        Ok(())
    }
    fn save_sound(&self, id: u32, out: &mut Vec<u8>) -> bool {
        let Some(at) = self.playing.find(id) else { return false };
        self.playing.save(|slot, name, p| {
            if slot == at {
                out.extend(format!("0 {name} {}\n=0", p.0[0]).bytes())
            }
        });
        true
    }
}

struct BusPlugin(Arc<Levels>);
impl Plugin for BusPlugin {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.test.context-buses",
        name: c"Context Buses Test",
        vendor: c"Oscairn",
        version: c"0.1.0",
        description: c"",
        url: c"",
        features: &[c"instrument"],
    };
    const PARAMS: &'static [Param] = &[Param::new(1, "Bus", 0.0, 2.0, 0.0)];
    const AUDIO_INPUTS: &'static [AudioPort] = &[];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const NOTE_OUTPUTS: &'static [NotePort] = &[];
    const SOUND_CONTEXTS: bool = true;
    const SOUND_SNAPSHOTS: bool = true;
    const CONTEXT_BUSES: u32 = 2;

    fn new(_: Host) -> Self {
        let (contexts, _playing) = Contexts::new(2, Patch::default());
        BusPlugin(Arc::new(Levels(contexts)))
    }
    fn sound_contexts(&self) -> Option<Arc<dyn SoundContexts>> {
        Some(self.0.clone())
    }
    fn render(&mut self, block: &mut Block) {
        assert!(block.context_output(0).is_none(), "bus 0 is Main, not a context bus");
        assert!(block.context_output(3).is_none(), "out-of-range bus returns None");
        let bus = block.param(1) as u32;
        let (l, r) = if bus != 0 && block.context_output(bus).is_some() {
            let [l, r] = block.context_output(bus).unwrap();
            (l, r)
        } else if let Some([l, r]) = block.outputs::<2>(0) {
            (l, r)
        } else {
            return;
        };
        l.fill(bus as f32 + 1.0);
        r.fill(-(bus as f32 + 1.0));
    }
}

oscairn_plugin::entry!(Synth, BusPlugin);

/// The host's side of the two tables.
struct Table<'a> {
    h: &'a Harness,
    x: sys::oscairn_plugin_sound_contexts,
    y: sys::oscairn_plugin_sound_snapshots,
}
impl<'a> Table<'a> {
    fn new(h: &'a Harness) -> Table<'a> {
        unsafe { Table { h, x: *h.extension(sys::OSCAIRN_EXT_SOUND_CONTEXTS).unwrap(), y: *h.extension(sys::OSCAIRN_EXT_SOUND_SNAPSHOTS).unwrap() } }
    }
    fn prepare(&self, name: &CStr, level: f64) -> Result<u32, String> {
        self.prepare_with(name, &[SoundParameter { id: LEVEL, value: level }], None)
    }
    fn prepare_with(&self, name: &CStr, values: &[SoundParameter], text: Option<&CStr>) -> Result<u32, String> {
        let mut m = [0 as c_char; 64];
        let text = text.map_or(null(), CStr::as_ptr);
        let id = unsafe { self.x.prepare.unwrap()(self.h.plugin(), name.as_ptr(), values.as_ptr(), values.len() as u32, text, null(), m.as_mut_ptr(), 64) };
        if id == CLAP_INVALID_ID {
            Err(unsafe { CStr::from_ptr(m.as_ptr()) }.to_str().unwrap().into())
        } else {
            Ok(id)
        }
    }
    fn select(&self, id: u32, channel: i16) -> bool {
        unsafe { self.x.select.unwrap()(self.h.plugin(), id, channel) }
    }
    fn discard(&self, id: u32) -> bool {
        unsafe { self.x.discard.unwrap()(self.h.plugin(), id) }
    }
    /// (id, name, channels, voices, idle) of each prepared slot.
    fn all(&self) -> Vec<(u32, String, u32, u32, bool)> {
        unsafe {
            (0..self.x.capacity.unwrap()(self.h.plugin()) + 1)
                .filter_map(|slot| {
                    let mut i = sys::oscairn_sound_context_info::default();
                    let name = |i: &sys::oscairn_sound_context_info| CStr::from_ptr(i.name.as_ptr()).to_str().unwrap().to_owned();
                    self.x.get.unwrap()(self.h.plugin(), slot, &mut i).then(|| (i.id, name(&i), i.selected_channels, i.active_voices, i.idle))
                })
                .collect()
        }
    }
    fn values(&self, id: u32) -> Option<f64> {
        let mut v = [SoundParameter { id: 0, value: 0.0 }];
        (unsafe { self.y.sound_values.unwrap()(self.h.plugin(), id, v.as_mut_ptr(), 1) } == 1).then_some(v[0].value)
    }
    fn prepare_snapshot(&self, bytes: &[u8]) -> Option<[u32; 16]> {
        unsafe extern "C" fn read(s: *const clap_istream, to: *mut c_void, size: u64) -> i64 {
            let rest = unsafe { &mut *(*s).ctx.cast::<&[u8]>() };
            let n = rest.len().min(size as usize);
            unsafe { std::ptr::copy_nonoverlapping(rest.as_ptr(), to.cast(), n) };
            *rest = &rest[n..];
            n as i64
        }
        let (mut rest, mut ids) = (bytes, [0; 16]);
        let s = clap_istream { ctx: (&raw mut rest).cast(), read: Some(read) };
        unsafe { self.y.prepare.unwrap()(self.h.plugin(), &s, ids.as_mut_ptr(), null_mut(), 0) }.then_some(ids)
    }
}

fn run(h: &mut Harness, events: &[Send]) -> f32 {
    let mut out = vec![vec![0.0; 8]; 2];
    h.process(&mut [], &mut out, events);
    out[0][7]
}
fn on(key: i16) -> Send {
    Send::NoteOn { time: 0, id: -1, key, velocity: 1.0 }
}
fn off(key: i16) -> Send {
    Send::NoteOff { time: 0, id: -1, key }
}
fn harness() -> Harness {
    Harness::new(&clap_entry, c"test.sounds", 48000.0, 64).unwrap()
}

#[test]
fn a_sound_is_prepared_selected_and_kept_while_it_sounds() {
    let mut h = harness();
    assert_eq!(run(&mut h, &[on(60)]), 1.0);
    let t = Table::new(&h);
    assert_eq!(t.all(), [(0, "Default".into(), 0xffff, 1, false)]);
    let (soft, loud) = (t.prepare(c"Soft", 0.5).unwrap(), t.prepare(c"Loud", 2.0).unwrap());
    assert_eq!(t.values(soft), Some(0.5));
    // Queued: pinned at once, and its values no longer read. A sound no longer wanted is not discarded early.
    assert!(t.select(soft, -1) && !t.discard(soft) && t.values(soft).is_none());
    assert!(!t.select(99, -1) && !t.select(soft, 16) && !t.select(soft, -2));

    // The held voice keeps the old sound; the next plays the new one, on every channel.
    assert_eq!(run(&mut h, &[on(62)]), 1.5);
    let t = Table::new(&h);
    assert_eq!(t.all(), [(0, "Default".into(), 0, 1, false), (soft, "Soft".into(), 0xffff, 1, false), (loud, "Loud".into(), 0, 0, true)]);
    assert!(!t.discard(soft) && !t.discard(0) && t.discard(loud) && !t.discard(loud) && !t.select(loud, 0));

    // A parameter changes the playing sound alone; one channel moves by itself.
    assert_eq!(run(&mut h, &[Send::Param { time: 0, id: LEVEL, value: 3.0 }]), 4.0);
    let t = Table::new(&h);
    assert!(t.select(0, 5));
    run(&mut h, &[off(62)]);
    let t = Table::new(&h);
    assert_eq!((t.all()[0].2, t.all()[1].2), (1 << 5, 0xffff & !(1 << 5)));
    // Unselected and rung out, it can go, and its slot takes another with a new id.
    assert!(t.select(0, -1) && !t.discard(soft));
    run(&mut h, &[]);
    let t = Table::new(&h);
    assert_eq!(t.values(soft), Some(3.0));
    assert!(t.discard(soft));
    let again = t.prepare(c"Again", 1.0).unwrap();
    assert_eq!(again, loud + 1);
    // The default sound stays though nothing plays it.
    assert!(t.select(again, -1));
    run(&mut h, &[off(60)]);
    let t = Table::new(&h);
    assert!(t.all()[0].4 && !t.discard(0));
}

#[test]
fn a_preparation_is_refused_with_its_reason() {
    let h = harness();
    let t = Table::new(&h);
    assert_eq!(t.prepare_with(c"Text", &[], Some(c"0.125")).map(|id| t.values(id)), Ok(Some(0.125)));
    assert_eq!(t.prepare_with(c"Text", &[], Some(c"?")), Err("line 1: not a level".into()));
    assert_eq!(t.prepare_with(c"Text", &[], Some(c"\xff")), Err("the patch is not UTF-8".into()));
    assert_eq!(t.prepare_with(c"P", &[SoundParameter { id: 9, value: 0.0 }], None), Err("unknown parameter".into()));
    let long = std::ffi::CString::new("n".repeat(64)).unwrap();
    assert_eq!(t.prepare(&long, 1.0), Err("invalid sound name".into()));
    // SAFETY: as Table's calls; a null name, and a null message, are refused quietly.
    unsafe {
        let (p, prepare) = (h.plugin(), t.x.prepare.unwrap());
        assert_eq!(prepare(p, null(), null(), 0, null(), null(), null_mut(), 0), CLAP_INVALID_ID);
        let preset = t.x.prepare_preset.unwrap();
        assert_ne!(preset(p, c"Q".as_ptr(), 1, null(), c"quiet".as_ptr(), null_mut(), 0), CLAP_INVALID_ID);
        assert_eq!(preset(p, c"Q".as_ptr(), 1, null(), c"none".as_ptr(), null_mut(), 0), CLAP_INVALID_ID);
        assert_eq!(preset(p, c"Q".as_ptr(), 0, null(), c"quiet".as_ptr(), null_mut(), 0), CLAP_INVALID_ID, "a file without a path");
    }
    assert!(t.prepare(c"Fourth", 1.0).is_ok());
    assert_eq!(t.prepare(c"Fifth", 1.0), Err("no free sound context".into()));
    // The queue holds 32; a refused selection leaves no pin behind.
    assert!((0..32).all(|_| t.select(0, 0)));
    assert!(!t.select(1, 0) && t.discard(1));
}

#[test]
fn a_state_holds_every_sound_and_the_queued_selections() {
    let mut h = harness();
    run(&mut h, &[on(60)]);
    let t = Table::new(&h);
    let soft = t.prepare(c"Soft", 0.5).unwrap();
    assert!(t.select(soft, 3));
    let state = h.save().unwrap();
    assert_eq!(String::from_utf8_lossy(&state), "0 Default 1\n1 Soft 0.5\n=0 0 0 1 0 0 0 0 0 0 0 0 0 0 0 0");
    // SAFETY: the contexts' own state is the plugin's (the host saves through it).
    assert_eq!(
        unsafe { (*t.x.state).save }.map(|f| f as usize),
        unsafe { h.extension::<clap_sys::ext::state::clap_plugin_state>(b"clap.state\0") }.unwrap().save.map(|f| f as usize)
    );

    // Refused: a selection of an empty slot, no default sound, too many slots. Nothing changes: the voice sounds on.
    for bad in ["0 Default 1\n=0 1", "1 Soft 1\n=1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1", "0 Default 1\n9 Far 1\n=0", ""] {
        assert!(!h.load(bad.as_bytes()), "{bad}");
    }
    assert_eq!(run(&mut h, &[]), 1.0);
    // A selection still queued is in the state, and does not outlive a load.
    assert!(Table::new(&h).select(soft, -1));
    assert!(String::from_utf8(h.save().unwrap()).unwrap().ends_with("=1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1"));
    assert!(h.load(b"0 Default 2\n2 Two 4\n=2"));
    assert_eq!(run(&mut h, &[]), 0.0, "every voice ended");
    let t = Table::new(&h);
    assert_eq!(t.all(), [(0, "Default".into(), 0xfffe, 0, false), (soft + 1, "Two".into(), 1, 0, false)]);
    assert_eq!(run(&mut h, &[on(60)]), 4.0);

    // One sound alone is a whole state of its own.
    unsafe extern "C" fn write(s: *const clap_ostream, from: *const c_void, size: u64) -> i64 {
        // SAFETY: our stream and the plugin's bytes.
        unsafe { (*(*s).ctx.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(from.cast(), size as usize)) };
        size as i64
    }
    let mut alone = Vec::<u8>::new();
    let stream = clap_ostream { ctx: (&raw mut alone).cast(), write: Some(write) };
    let t = Table::new(&h);
    // SAFETY: as Table's calls.
    assert!(unsafe { t.y.save_sound.unwrap()(h.plugin(), soft + 1, &stream) && !t.y.save_sound.unwrap()(h.plugin(), 77, &stream) });
    assert_eq!(alone, b"0 Two 4\n=0");
}

#[test]
fn a_snapshot_is_prepared_beside_all_or_nothing_and_rings_out() {
    let mut h = harness();
    run(&mut h, &[on(60)]);
    let t = Table::new(&h);
    assert_eq!(t.prepare_snapshot(b"0 A 2\n1 B 3\n2 C 4\n3 D 5\n=0"), None, "four sounds, three slots");
    assert_eq!(t.prepare_snapshot(b"0 A 2\n=0 3"), None, "an empty slot selected");
    assert_eq!(t.all().len(), 1);
    let ids = t.prepare_snapshot(b"0 A 2\n1 B 3\n=1 0").unwrap();
    assert!(ids[0] != ids[1] && ids[1] == ids[2] && t.values(ids[0]) == Some(3.0) && t.values(ids[1]) == Some(2.0));
    assert!(t.select(ids[0], -1));

    let ring = |h: &mut Harness, events: &[Send]| {
        let mut buffers = [[0.0f32; 8]; 4];
        let mut channels = buffers.each_mut().map(|b| b.as_mut_ptr());
        let b = clap_audio_buffer { data32: channels.as_mut_ptr(), data64: null_mut(), channel_count: 4, latency: 0, constant_mask: 0 };
        let set = Table::new(h).y.ring_out.unwrap();
        // SAFETY: the buffer and its channels live through the process call, the only one that uses them.
        unsafe { set(h.plugin(), &b) };
        let main = run(h, events);
        // SAFETY: read through the pointers the plugin wrote through.
        (main, unsafe { *channels[0].add(7) }, unsafe { *channels[2].add(7) })
    };
    // The held note's sound retires into the first pair; the new one plays on the main port.
    assert_eq!(ring(&mut h, &[Send::NoteOn { time: 4, id: -1, key: 62, velocity: 1.0 }]), (3.0, 1.0, 0.0));
    // SAFETY: as Table's calls.
    assert!(unsafe { Table::new(&h).y.choke_retiring.unwrap()(h.plugin()) });
    assert_eq!(ring(&mut h, &[]), (3.0, 0.0, 1.0));
    // The buffer was for that block alone; one with too few channels is none.
    assert_eq!(run(&mut h, &[]), 4.0);
    let mut buffers = [[0.0f32; 8]; 2];
    let mut channels = buffers.each_mut().map(|b| b.as_mut_ptr());
    let b = clap_audio_buffer { data32: channels.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    unsafe { Table::new(&h).y.ring_out.unwrap()(h.plugin(), &b) };
    assert_eq!(run(&mut h, &[]), 4.0);
}

#[test]
fn draft_5_context_outputs_route_outside_clap_ports_and_keep_draft_4_compat() {
    let mut h = Harness::new(&clap_entry, c"org.oscairn.test.context-buses", 48000.0, 8).unwrap();
    // Only 1 CLAP audio output port (Main); draft-4 and draft-5 tables are both served.
    let ports = unsafe { h.extension::<clap_sys::ext::audio_ports::clap_plugin_audio_ports>(clap_sys::ext::audio_ports::CLAP_EXT_AUDIO_PORTS.to_bytes_with_nul()) }.unwrap();
    assert_eq!(unsafe { ports.count.unwrap()(h.plugin(), false) }, 1);
    assert!(unsafe { h.extension::<sys::oscairn_plugin_sound_snapshots>(sys::OSCAIRN_EXT_SOUND_SNAPSHOTS_DRAFT_4) }.is_some());
    let snap = unsafe { *h.extension::<sys::oscairn_plugin_sound_snapshots>(sys::OSCAIRN_EXT_SOUND_SNAPSHOTS).unwrap() };
    assert_eq!(unsafe { snap.context_bus_count.unwrap()(h.plugin()) }, 2);

    // Without context_outputs, bus 2 falls back to Main.
    let mut main = vec![vec![0.0f32; 8]; 2];
    h.process(&mut [], &mut main, &[Send::Param { time: 0, id: 1, value: 2.0 }]);
    assert_eq!((main[0][7], main[1][7]), (3.0, -3.0));

    // With context_outputs, bus 2 writes into buffers[1] (1-based) and leaves Main & buffers[0] silent.
    let mut b1 = [[0.0f32; 8]; 2];
    let mut b2 = [[0.0f32; 8]; 2];
    let mut p1 = b1.each_mut().map(|c| c.as_mut_ptr());
    let mut p2 = b2.each_mut().map(|c| c.as_mut_ptr());
    let bufs = [
        clap_audio_buffer { data32: p1.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 },
        clap_audio_buffer { data32: p2.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 },
    ];
    unsafe { snap.context_outputs.unwrap()(h.plugin(), bufs.as_ptr(), 2) };
    main.iter_mut().for_each(|c| c.fill(0.0));
    h.process(&mut [], &mut main, &[]);
    assert_eq!((main[0][7], b1[0][7], b2[0][7], b2[1][7]), (0.0, 0.0, 3.0, -3.0));

    // A subsequent process() without context_outputs() sees no context buffers again (valid for one call only).
    main.iter_mut().for_each(|c| c.fill(0.0));
    h.process(&mut [], &mut main, &[]);
    assert_eq!(main[0][7], 3.0);
}

#[test]
fn the_audio_side_allocates_nothing() {
    let mut h = harness();
    let t = Table::new(&h);
    let id = t.prepare(c"Soft", 0.5).unwrap();
    assert!(t.select(id, -1) && t.select(0, 1));
    let mut out = vec![vec![0.0; 8]; 2];
    TOUCHED.set(0);
    COUNTING.set(true);
    h.process(&mut [], &mut out, &[on(60), off(60), on(61)]);
    COUNTING.set(false);
    assert_eq!((out[0][7], TOUCHED.get()), (0.5, 0));
}

/// Ends the audio side when the main one is done, or has failed.
struct Stop<'a>(&'a AtomicBool);
impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

/// The main thread prepares, selects, reads and discards as fast as it can while the audio thread starts and ends
/// voices and changes the patches it plays. Every patch either side sees must be whole.
#[test]
fn two_threads_never_share_a_patch_being_written() {
    let (main, mut audio) = Contexts::new(4, Patch::default());
    let (stop, changes) = (AtomicBool::new(false), AtomicU32::new(0));
    let whole = |p: &Patch| assert!(p.0.len() == 2 && p.0[0] == p.0[1], "{p:?}");
    std::thread::scope(|scope| {
        let playing = scope.spawn(|| {
            let (mut voices, mut n) = (Vec::new(), 0u32);
            while !stop.load(Relaxed) {
                n = n.wrapping_add(1);
                while audio.next_change().is_some() {
                    changes.fetch_add(1, Relaxed);
                }
                voices.push(audio.voice_started(n as usize & 15));
                voices.iter().for_each(|&v| whole(audio.patch(v).unwrap()));
                let slot = audio.slot(n as usize >> 4 & 15);
                audio.patch_mut(slot).unwrap().0.fill(f64::from(n));
                if voices.len() > 3 {
                    audio.voice_ended(voices.remove(0));
                }
            }
        });
        let running = Stop(&stop);
        let (mut ids, mut discarded) = (Vec::new(), 0);
        // Until both sides did plenty, however the threads are scheduled.
        let (start, mut i) = (Instant::now(), 0u32);
        while i < 200_000 || changes.load(Relaxed) < 1000 || discarded < 1000 {
            assert!(!playing.is_finished() && start.elapsed().as_secs() < 60, "{i} rounds, {changes:?} changes, {discarded} discarded");
            i += 1;
            if let Ok(id) = main.prepare("x", Patch(vec![f64::from(i); 2])) {
                ids.push(id);
            }
            let id = ids[i as usize % ids.len()];
            main.with_unselected(id, whole);
            main.select(id, if i & 1 == 0 { None } else { Some((i >> 1 & 15) as u8) });
            ids.retain(|&id| {
                !main.discard(id) || {
                    discarded += 1;
                    false
                }
            });
            if ids.is_empty() {
                ids.push(0);
            }
            ids.dedup();
        }
        drop(running);
        playing.join().unwrap();
    });
}
