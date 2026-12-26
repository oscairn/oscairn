// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0049 step 1: the graph's staged note side in Rust: note
//! connections with their ledgers and zones, draining marks, MIDI taps and harmonies. Control thread only; the audio
//! thread reaches the ledgers through the plans that hold them.

use crate::edit::Facts;
use crate::route::{NoteRoute, Zone};
use crate::run::Harmony;
use std::cell::UnsafeCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::sync::Arc;

const GRAPH_INPUT: u32 = 0xFFFF_FFFE;
type Edge = (u32, u32);

/// One ledger, freed when its last holder (notes, a graph, a plan) lets go.
struct Ledger(*mut NoteRoute);
impl Ledger {
    fn new(ports: u32, clap: u16, fade_frames: u32) -> Ledger {
        Ledger(crate::rust_core_route_new(ports, clap, fade_frames))
    }
}
impl Drop for Ledger {
    fn drop(&mut self) {
        // SAFETY: made by rust_core_route_new and freed once, here.
        unsafe { crate::rust_core_route_free(self.0) }
    }
}
/// A harmony's held keys and the last harmony sent, which the audio thread writes through `last`.
struct Held {
    route: Ledger,
    last: UnsafeCell<Harmony>,
}
// SAFETY: holders only share and drop them (atomically counted, as the C++'s shared_ptr); what they point to is
// touched by the audio thread alone, through the plan that holds them.
unsafe impl Send for Ledger {}
// SAFETY: as above.
unsafe impl Sync for Ledger {}
// SAFETY: as above.
unsafe impl Send for Held {}
// SAFETY: as above.
unsafe impl Sync for Held {}

/// The lists the edits give.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Note {
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) ledger: *mut NoteRoute,
    pub(crate) zones: *const Zone,
    pub(crate) zone_count: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tap {
    pub(crate) key: u32,
    pub(crate) from: u32,
    pub(crate) destination: u64,
    pub(crate) ports: u64,
    pub(crate) channel: u8,
    pub(crate) zones: *const Zone,
    pub(crate) zone_count: u32,
    pub(crate) ledger: *mut NoteRoute,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HarmonyStaged {
    pub(crate) key: u32,
    pub(crate) input: bool,
    pub(crate) root: u8,
    pub(crate) scale: u16,
    pub(crate) zones: *const Zone,
    pub(crate) zone_count: u32,
    pub(crate) nodes: *const u32,
    pub(crate) node_count: u32,
    pub(crate) ledger: *mut NoteRoute,
    pub(crate) last: *mut c_void,
}

/// A harmony as set, its zones and nodes, and its held keys.
type StagedHarmony = (HarmonyStaged, Vec<Zone>, Vec<u32>, Arc<Held>);
#[derive(Default)]
pub struct Notes {
    edges: BTreeMap<Edge, Arc<Ledger>>,
    zones: BTreeMap<Edge, Vec<Zone>>,
    draining: BTreeSet<Edge>,
    taps: Vec<(Tap, Vec<Zone>, Arc<Ledger>)>,
    harmonies: Vec<StagedHarmony>,
    // What the lists hand out, made again after each change.
    list: Vec<Note>,
    draining_list: Vec<u32>,
    tap_list: Vec<Tap>,
    harmony_list: Vec<HarmonyStaged>,
}
pub struct Hold {
    _ledgers: Vec<Arc<Ledger>>,
    _held: Vec<Arc<Held>>,
}

/// The caller's array of `count`, copied byte for byte (zones keep their bits, padding included).
unsafe fn copied<T: Copy>(data: *const T, count: u32) -> Vec<T> {
    let mut v = Vec::with_capacity(count as usize);
    if count != 0 {
        // SAFETY: the caller's contract: `count` readable values.
        unsafe {
            std::ptr::copy_nonoverlapping(data, v.as_mut_ptr(), count as usize);
            v.set_len(count as usize);
        }
    }
    v
}
fn listed<T>(list: &[T], data: *mut *const T) -> u32 {
    // SAFETY: slice's contract: `data` is writable.
    unsafe { *data = list.as_ptr() };
    list.len() as u32
}

impl Notes {
    fn listed(&mut self) {
        let zones = &self.zones;
        self.list = self
            .edges
            .iter()
            .map(|(&(from, to), ledger)| {
                let z = zones.get(&(from, to)).map_or(&[][..], |z| &z[..]);
                Note { from, to, ledger: ledger.0, zones: if z.is_empty() { std::ptr::null() } else { z.as_ptr() }, zone_count: z.len() as u32 }
            })
            .collect();
        self.draining_list = self.draining.iter().flat_map(|&(from, to)| [from, to]).collect();
        self.tap_list = self.taps.iter().map(|(t, z, ledger)| Tap { zones: z.as_ptr(), zone_count: z.len() as u32, ledger: ledger.0, ..*t }).collect();
        self.harmony_list = self
            .harmonies
            .iter()
            .map(|(h, z, nodes, held)| HarmonyStaged {
                zones: z.as_ptr(),
                zone_count: z.len() as u32,
                nodes: nodes.as_ptr(),
                node_count: nodes.len() as u32,
                ledger: held.route.0,
                last: held.last.get().cast(),
                ..*h
            })
            .collect();
    }
}

pub(crate) unsafe extern "C" fn create() -> *mut Notes {
    let mut n = Notes::default();
    n.listed();
    Box::into_raw(Box::new(n))
}
pub(crate) unsafe extern "C" fn destroy(n: *mut Notes) {
    if !n.is_null() {
        // SAFETY: made by create or save, destroyed once.
        drop(unsafe { Box::from_raw(n) });
    }
}
pub(crate) unsafe extern "C" fn connect(n: *mut Notes, from: u32, to: u32, zones: *const Zone, count: u32, ports: u32, clap: u16, fade_frames: u32) {
    // SAFETY: slice's contract.
    let (n, zones) = unsafe { (&mut *n, copied(zones, count)) };
    n.edges.entry((from, to)).or_insert_with(|| Arc::new(Ledger::new(ports, clap, fade_frames)));
    if zones.is_empty() {
        n.zones.remove(&(from, to));
    } else {
        n.zones.insert((from, to), zones);
    }
    n.listed();
}
pub(crate) unsafe extern "C" fn disconnect(n: *mut Notes, from: u32, to: u32) {
    // SAFETY: slice's contract.
    let n = unsafe { &mut *n };
    n.edges.remove(&(from, to));
    n.zones.remove(&(from, to));
    n.draining.remove(&(from, to));
    n.listed();
}
pub(crate) unsafe extern "C" fn set_draining(n: *mut Notes, from: u32, to: u32, draining: bool) {
    // SAFETY: slice's contract.
    let n = unsafe { &mut *n };
    if draining {
        n.draining.insert((from, to));
    } else {
        n.draining.remove(&(from, to));
    }
    n.listed();
}
pub(crate) unsafe extern "C" fn erase_node(n: *mut Notes, node: u32, draining: bool) {
    // SAFETY: slice's contract.
    let n = unsafe { &mut *n };
    let keep = |&(from, to): &Edge| from != node && to != node;
    n.edges.retain(|e, _| keep(e));
    n.zones.retain(|e, _| keep(e));
    if draining {
        n.draining.retain(keep);
    }
    n.listed();
}
pub(crate) unsafe extern "C" fn carry_over(n: *mut Notes, current: *const Notes, ids: *const u32, count: u32) {
    // SAFETY: slice's contract.
    let (n, current, ids) = unsafe { (&mut *n, &*current, copied(ids, count)) };
    for (&edge, ledger) in &current.edges {
        if ids.contains(&edge.1) && (ids.contains(&edge.0) || edge.0 == GRAPH_INPUT) {
            n.edges.entry(edge).or_insert_with(|| ledger.clone());
            n.draining.insert(edge);
            if let Some(z) = current.zones.get(&edge) {
                n.zones.insert(edge, z.clone());
            }
        }
    }
    n.listed();
}
pub(crate) unsafe extern "C" fn take_notes(n: *mut Notes, facts: *const Facts, current: *const Notes, from: u32, node: u32) {
    // SAFETY: slice's contract.
    let (n, f, current) = unsafe { (&mut *n, &*facts, &*current) };
    for (&edge, ledger) in &current.edges {
        if edge.1 != from {
            continue;
        }
        let key = (edge.0, node);
        if edge.0 == GRAPH_INPUT {
            // The input's connection takes over the old ledger; with none, the held notes are released.
            if let Some(l) = n.edges.get_mut(&key) {
                *l = ledger.clone();
            }
            continue;
        }
        if !f.retiring(edge.0) || n.edges.contains_key(&key) {
            continue;
        }
        n.edges.insert(key, ledger.clone());
        n.draining.insert(key);
        if let Some(z) = current.zones.get(&edge) {
            n.zones.insert(key, z.clone());
        }
    }
    n.listed();
}
pub(crate) unsafe extern "C" fn set_taps(n: *mut Notes, taps: *const Tap, count: u32, kept: *const i32) {
    // SAFETY: slice's contract, each tap's zones included.
    let (n, taps, kept) = unsafe { (&mut *n, copied(taps, count), copied(kept, count)) };
    let taken = taps
        .iter()
        .zip(&kept)
        .map(|(t, &k)| {
            // SAFETY: as above.
            let zones = unsafe { copied(t.zones, t.zone_count) };
            let ledger = if k >= 0 { n.taps[k as usize].2.clone() } else { Arc::new(Ledger::new(16, 0, 0)) };
            (*t, zones, ledger)
        })
        .collect();
    n.taps = taken;
    n.listed();
}
pub(crate) unsafe extern "C" fn set_harmonies(n: *mut Notes, harmonies: *const HarmonyStaged, count: u32, kept: *const i32) {
    // SAFETY: slice's contract, each harmony's zones and nodes included.
    let (n, harmonies, kept) = unsafe { (&mut *n, copied(harmonies, count), copied(kept, count)) };
    let taken = harmonies
        .iter()
        .zip(&kept)
        .map(|(h, &k)| {
            // SAFETY: as above.
            let (zones, nodes) = unsafe { (copied(h.zones, h.zone_count), copied(h.nodes, h.node_count)) };
            let held = if k >= 0 {
                n.harmonies[k as usize].3.clone()
            } else {
                Arc::new(Held { route: Ledger::new(16, 0, 0), last: UnsafeCell::new(Harmony::default()) })
            };
            (*h, zones, nodes, held)
        })
        .collect();
    n.harmonies = taken;
    n.listed();
}
pub(crate) unsafe extern "C" fn connections(n: *const Notes, data: *mut *const Note) -> u32 {
    // SAFETY: slice's contract.
    listed(unsafe { &(*n).list }, data)
}
pub(crate) unsafe extern "C" fn draining(n: *const Notes, pairs: *mut *const u32) -> u32 {
    // SAFETY: slice's contract.
    listed(unsafe { &(*n).draining_list }, pairs) / 2
}
pub(crate) unsafe extern "C" fn taps(n: *const Notes, data: *mut *const Tap) -> u32 {
    // SAFETY: slice's contract.
    listed(unsafe { &(*n).tap_list }, data)
}
pub(crate) unsafe extern "C" fn harmonies(n: *const Notes, data: *mut *const HarmonyStaged) -> u32 {
    // SAFETY: slice's contract.
    listed(unsafe { &(*n).harmony_list }, data)
}
pub(crate) unsafe extern "C" fn hold(n: *const Notes) -> *mut Hold {
    // SAFETY: slice's contract.
    let n = unsafe { &*n };
    let ledgers = n.edges.values().chain(n.taps.iter().map(|t| &t.2)).cloned().collect();
    Box::into_raw(Box::new(Hold { _ledgers: ledgers, _held: n.harmonies.iter().map(|h| h.3.clone()).collect() }))
}
pub(crate) unsafe extern "C" fn release(h: *mut Hold) {
    if !h.is_null() {
        // SAFETY: made by hold, released once.
        drop(unsafe { Box::from_raw(h) });
    }
}
