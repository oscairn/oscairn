// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0049 step 1: the graph's staged note side (graph_edit.h's oscairn_graph_note_edits) in Rust: note
//! connections with their ledgers and zones, draining marks, MIDI taps and harmonies. engine-graph-notes-diff
//! replays against it the answers of the C++ it replaced (graph_notes_cpp.cpp, recorded before its deletion). Control thread only; the audio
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

/// graph_edit.h's lists (the C++'s layouts).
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
    // SAFETY: graph_edit.h's contract: `data` is writable.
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
    // SAFETY: graph_edit.h's contract.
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
    // SAFETY: graph_edit.h's contract.
    let n = unsafe { &mut *n };
    n.edges.remove(&(from, to));
    n.zones.remove(&(from, to));
    n.draining.remove(&(from, to));
    n.listed();
}
pub(crate) unsafe extern "C" fn set_draining(n: *mut Notes, from: u32, to: u32, draining: bool) {
    // SAFETY: graph_edit.h's contract.
    let n = unsafe { &mut *n };
    if draining {
        n.draining.insert((from, to));
    } else {
        n.draining.remove(&(from, to));
    }
    n.listed();
}
pub(crate) unsafe extern "C" fn erase_node(n: *mut Notes, node: u32, draining: bool) {
    // SAFETY: graph_edit.h's contract.
    let n = unsafe { &mut *n };
    let keep = |&(from, to): &Edge| from != node && to != node;
    n.edges.retain(|e, _| keep(e));
    n.zones.retain(|e, _| keep(e));
    if draining {
        n.draining.retain(keep);
    }
    n.listed();
}
unsafe extern "C" fn save(n: *const Notes) -> *mut Notes {
    // SAFETY: graph_edit.h's contract.
    let n = unsafe { &*n };
    let mut s = Notes { edges: n.edges.clone(), zones: n.zones.clone(), ..Notes::default() };
    s.listed();
    Box::into_raw(Box::new(s))
}
unsafe extern "C" fn restore(n: *mut Notes, saved: *const Notes) {
    // SAFETY: graph_edit.h's contract.
    let (n, s) = unsafe { (&mut *n, &*saved) };
    n.edges = s.edges.clone();
    n.zones = s.zones.clone();
    n.listed();
}
pub(crate) unsafe extern "C" fn carry_over(n: *mut Notes, current: *const Notes, ids: *const u32, count: u32) {
    // SAFETY: graph_edit.h's contract.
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
    // SAFETY: graph_edit.h's contract.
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
    // SAFETY: graph_edit.h's contract, each tap's zones included.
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
    // SAFETY: graph_edit.h's contract, each harmony's zones and nodes included.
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
    // SAFETY: graph_edit.h's contract.
    listed(unsafe { &(*n).list }, data)
}
pub(crate) unsafe extern "C" fn draining(n: *const Notes, pairs: *mut *const u32) -> u32 {
    // SAFETY: graph_edit.h's contract.
    listed(unsafe { &(*n).draining_list }, pairs) / 2
}
pub(crate) unsafe extern "C" fn taps(n: *const Notes, data: *mut *const Tap) -> u32 {
    // SAFETY: graph_edit.h's contract.
    listed(unsafe { &(*n).tap_list }, data)
}
pub(crate) unsafe extern "C" fn harmonies(n: *const Notes, data: *mut *const HarmonyStaged) -> u32 {
    // SAFETY: graph_edit.h's contract.
    listed(unsafe { &(*n).harmony_list }, data)
}
pub(crate) unsafe extern "C" fn hold(n: *const Notes) -> *mut Hold {
    // SAFETY: graph_edit.h's contract.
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

/// graph_edit.h's oscairn_graph_note_edits.
#[repr(C)]
pub struct NoteEdits {
    create: unsafe extern "C" fn() -> *mut Notes,
    destroy: unsafe extern "C" fn(*mut Notes),
    connect: unsafe extern "C" fn(*mut Notes, u32, u32, *const Zone, u32, u32, u16, u32),
    disconnect: unsafe extern "C" fn(*mut Notes, u32, u32),
    set_draining: unsafe extern "C" fn(*mut Notes, u32, u32, bool),
    erase_node: unsafe extern "C" fn(*mut Notes, u32, bool),
    save: unsafe extern "C" fn(*const Notes) -> *mut Notes,
    restore: unsafe extern "C" fn(*mut Notes, *const Notes),
    carry_over: unsafe extern "C" fn(*mut Notes, *const Notes, *const u32, u32),
    take_notes: unsafe extern "C" fn(*mut Notes, *const Facts, *const Notes, u32, u32),
    set_taps: unsafe extern "C" fn(*mut Notes, *const Tap, u32, *const i32),
    set_harmonies: unsafe extern "C" fn(*mut Notes, *const HarmonyStaged, u32, *const i32),
    connections: unsafe extern "C" fn(*const Notes, *mut *const Note) -> u32,
    draining: unsafe extern "C" fn(*const Notes, *mut *const u32) -> u32,
    taps: unsafe extern "C" fn(*const Notes, *mut *const Tap) -> u32,
    harmonies: unsafe extern "C" fn(*const Notes, *mut *const HarmonyStaged) -> u32,
    hold: unsafe extern "C" fn(*const Notes) -> *mut Hold,
    release: unsafe extern "C" fn(*mut Hold),
}

#[no_mangle]
pub static rust_graph_note_edits: NoteEdits = NoteEdits {
    create,
    destroy,
    connect,
    disconnect,
    set_draining,
    erase_node,
    save,
    restore,
    carry_over,
    take_notes,
    set_taps,
    set_harmonies,
    connections,
    draining,
    taps,
    harmonies,
    hold,
    release,
};

/// engine-graph-notes-diff: random edits on two note graphs (a current graph and its replacement) held to the digests
/// recorded from the C++ they replaced: connections made, rezoned and taken apart, draining marks, nodes erased, saves put
/// back, connections carried over and taken over from the other graph, taps and harmonies replaced keeping or renewing their
/// ledgers, plans' holds kept past their notes, and the two graphs swapped and renewed. After every edit both graphs are
/// folded whole: every list and field, zones bit for bit, each ledger's shape, and which ledgers are shared, numbered by
/// first appearance across both graphs.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::digests::{cpp_zone, Digests, Rng};
    use crate::edit::{self, Port, Tap as KeepTap};
    use std::collections::VecDeque;

    const INPUT: u32 = 0xFFFF_FFFE;

    unsafe extern "C" fn no_node(_: *mut c_void, _: u32) -> bool {
        false
    }
    unsafe extern "C" fn no_ports(_: *mut c_void, _: u32, _: bool, _: *mut Port, _: u32) -> u32 {
        0
    }
    unsafe extern "C" fn no_main(_: *mut c_void, _: u32, _: bool, _: *mut u32, _: u32) -> u32 {
        0
    }
    unsafe extern "C" fn no_channels(_: *mut c_void, _: u32, _: bool) -> u32 {
        0
    }
    // The context is the table of retiring marks, changed only between edits.
    unsafe extern "C" fn is_retiring(c: *mut c_void, id: u32) -> bool {
        // SAFETY: the context is the live table `facts` was made from.
        unsafe { (*c.cast::<BTreeMap<u32, bool>>()).get(&id).copied().unwrap_or(false) }
    }
    fn facts(retiring: &BTreeMap<u32, bool>) -> Facts {
        Facts {
            context: (retiring as *const BTreeMap<u32, bool>).cast_mut().cast(),
            exists: no_node,
            ports: no_ports,
            main_ports: no_main,
            rings_out: no_node,
            channels: no_channels,
            retiring: is_retiring,
            note_ports: no_channels,
        }
    }

    fn any_node(rng: &mut Rng) -> u32 {
        if rng.chance(20) {
            return INPUT;
        }
        1 + rng.draw(6)
    }
    fn random_zones(rng: &mut Rng) -> Vec<Zone> {
        let count = if rng.chance(40) { 0 } else { 1 + rng.draw(8) };
        (0..count)
            .map(|_| {
                let mut z = cpp_zone();
                z.part = rng.draw(3);
                z.low_key = rng.draw(128) as u8;
                z.transpose = (rng.draw(25) as i8) - 12;
                if rng.chance(5) {
                    z.curve = f64::NAN;
                }
                let velocity = rng.draw(4);
                z.low_velocity = velocity as f64 / 8.0;
                z
            })
            .collect()
    }
    fn some_nodes(rng: &mut Rng) -> Vec<u32> {
        (1..=6).filter(|_| rng.chance(40)).collect()
    }
    fn list<T: Copy>(f: unsafe extern "C" fn(*const Notes, *mut *const T) -> u32, n: *const Notes) -> Vec<T> {
        let mut data = std::ptr::null();
        // SAFETY: a live graph and somewhere to write; the list is copied before the next change.
        unsafe {
            let count = f(n, &mut data);
            crate::edit::slice(data, count).to_vec()
        }
    }
    /// Whether each new tap or harmony took the ledger `keep` names, or a new one.
    fn kept_as_said(before: &[*mut NoteRoute], after: &[*mut NoteRoute], keep: &[i32]) -> bool {
        keep.iter().enumerate().all(|(i, &k)| if k >= 0 { after[i] == before[k as usize] } else { !before.contains(&after[i]) })
    }

    // Both graphs whole into the digests: every list and field, each ledger's shape, and ledgers (and harmonies' last chords)
    // numbered by first appearance across both graphs.
    fn fold(d: &mut Digests, a: [*mut Notes; 2]) {
        let mut ids: Vec<*const c_void> = Vec::new();
        fn id(ids: &mut Vec<*const c_void>, p: *const c_void) -> u32 {
            match ids.iter().position(|&x| x == p) {
                Some(i) => i as u32,
                None => {
                    ids.push(p);
                    ids.len() as u32 - 1
                }
            }
        }
        fn ledger(d: &mut Digests, ids: &mut Vec<*const c_void>, x: *mut NoteRoute) {
            d.add(id(ids, x.cast()));
            let (mut p, mut c, mut f) = (0u32, 0u16, 0u32);
            // SAFETY: a live ledger and somewhere to write.
            unsafe { crate::rust_core_route_shape(x, &mut p, &mut c, &mut f) };
            d.add(p);
            d.add(c);
            d.add(f);
        }
        for g in a {
            let notes = list(connections, g);
            d.add(notes.len() as u32);
            for n in &notes {
                d.add(n.from);
                d.add(n.to);
                ledger(d, &mut ids, n.ledger);
                // SAFETY: the zones the list names, `zone_count` of them.
                d.zones(unsafe { crate::edit::slice(n.zones, n.zone_count) });
            }
            let mut data = std::ptr::null();
            // SAFETY: a live graph and somewhere to write; `2 * k` IDs are read before the next change.
            let draining_ids = unsafe {
                let k = draining(g, &mut data);
                crate::edit::slice(data, 2 * k).to_vec()
            };
            d.add(draining_ids.len() as u32 / 2);
            for v in draining_ids {
                d.add(v);
            }
            let taps = list(taps, g);
            d.add(taps.len() as u32);
            for t in &taps {
                d.add(t.key);
                d.add(t.from);
                d.add(t.destination);
                d.add(t.ports);
                d.add(t.channel);
                ledger(d, &mut ids, t.ledger);
                // SAFETY: as above.
                d.zones(unsafe { crate::edit::slice(t.zones, t.zone_count) });
            }
            let harmonies = list(harmonies, g);
            d.add(harmonies.len() as u32);
            for h in &harmonies {
                d.add(h.key);
                d.add(h.input);
                d.add(h.root);
                d.add(h.scale);
                d.add(h.node_count);
                // SAFETY: the nodes the list names.
                for &n in unsafe { crate::edit::slice(h.nodes, h.node_count) } {
                    d.add(n);
                }
                ledger(d, &mut ids, h.ledger);
                d.add(id(&mut ids, h.last));
                // SAFETY: as above.
                d.zones(unsafe { crate::edit::slice(h.zones, h.zone_count) });
            }
        }
    }

    #[test]
    fn notes_replay_the_recorded_digests() {
        let mut rng = Rng::new();
        let mut d = Digests::new();
        let (mut shared, mut kept, mut renewed, mut taken) = (0usize, 0usize, 0usize, 0usize);
        for run in 0..400 {
            // SAFETY: made here, destroyed once each (renewed ones too).
            let mut r = unsafe { [create(), create()] };
            let mut saved: [*mut Notes; 2] = [std::ptr::null_mut(); 2];
            let mut holds: VecDeque<*mut Hold> = VecDeque::new();
            let mut retiring: BTreeMap<u32, bool> = BTreeMap::new();
            for step in 0..200 {
                let g = if rng.chance(30) { 1 } else { 0 };
                let op = rng.draw(15);
                let (t, other) = (r[g], r[1 - g]);
                match op {
                    0..=2 => {
                        let zones = random_zones(&mut rng);
                        let from = any_node(&mut rng);
                        let to = 1 + rng.draw(6);
                        let ports = rng.draw(4);
                        let fade = if rng.draw(2) != 0 { 240 } else { 0 };
                        let clap = rng.draw(65536) as u16;
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { connect(t, from, to, zones.as_ptr(), zones.len() as u32, ports, clap, fade) };
                    }
                    3 => {
                        let l = list(connections, t);
                        let n = l.len() as u32;
                        let from = if n > 0 && rng.chance(70) { l[rng.draw(n) as usize].from } else { any_node(&mut rng) };
                        let to = if n > 0 && rng.chance(70) { l[rng.draw(n) as usize].to } else { 1 + rng.draw(6) };
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { disconnect(t, from, to) };
                    }
                    4 => {
                        let from = any_node(&mut rng);
                        let to = 1 + rng.draw(6);
                        let on = rng.chance(60);
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { set_draining(t, from, to, on) };
                    }
                    5 => {
                        let node = any_node(&mut rng);
                        let on = rng.chance(50);
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { erase_node(t, node, on) };
                    }
                    6 => {
                        // a save, or a save put back (Graph::replace on failure)
                        if !saved[g].is_null() && rng.chance(60) {
                            // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                            unsafe { restore(t, saved[g]) };
                        }
                        if !saved[g].is_null() {
                            // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                            unsafe { destroy(saved[g]) };
                        }
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        saved[g] = unsafe { save(t) };
                    }
                    7 => {
                        let ids = some_nodes(&mut rng);
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { carry_over(t, other, ids.as_ptr(), ids.len() as u32) };
                    }
                    8 => {
                        for id in 1..=6 {
                            if rng.chance(30) {
                                let e = retiring.entry(id).or_default();
                                *e = !*e;
                            }
                        }
                        let from = 1 + rng.draw(6);
                        let node = 1 + rng.draw(6);
                        let f = facts(&retiring);
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { take_notes(t, &f, other, from, node) };
                    }
                    9 | 10 => {
                        // every tap replaced, as Graph::setMidiTaps: some keep their ledgers
                        let old = list(taps, t);
                        let zones: Vec<Vec<Zone>> = (0..rng.draw(5)).map(|_| Vec::new()).collect();
                        let mut zones = zones;
                        let mut staged = Vec::new();
                        let (o, mut n): (Vec<KeepTap>, Vec<KeepTap>) = (old.iter().map(|t| KeepTap { key: t.key, from: t.from, destination: t.destination }).collect(), Vec::new());
                        for z in &mut zones {
                            *z = random_zones(&mut rng);
                            let key = rng.draw(4);
                            let from = if rng.chance(50) { INPUT } else { 1 + rng.draw(2) };
                            let destination = rng.draw(2) as u64;
                            let ports = rng.draw(8) as u64;
                            let channel = rng.draw(17) as u8;
                            staged.push(Tap { key, from, destination, ports, channel, zones: z.as_ptr(), zone_count: z.len() as u32, ledger: std::ptr::null_mut() });
                            n.push(KeepTap { key, from, destination });
                        }
                        let mut keep = vec![0i32; n.len()];
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { edit::keep_taps(o.as_ptr(), o.len() as u32, n.as_ptr(), n.len() as u32, keep.as_mut_ptr()) };
                        for &x in &keep {
                            if x >= 0 {
                                kept += 1;
                            } else {
                                renewed += 1;
                            }
                            d.add(x);
                        }
                        let before: Vec<_> = old.iter().map(|t| t.ledger).collect();
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { set_taps(t, staged.as_ptr(), staged.len() as u32, keep.as_ptr()) };
                        let after: Vec<_> = list(taps, t).iter().map(|t| t.ledger).collect();
                        assert!(after.len() == keep.len() && kept_as_said(&before, &after, &keep), "which taps kept their ledgers, edit {step}");
                    }
                    11 => {
                        // every harmony replaced, as Graph::setHarmonies
                        let old = list(harmonies, t);
                        let count = rng.draw(4) as usize;
                        let mut zones: Vec<Vec<Zone>> = vec![Vec::new(); count];
                        let mut nodes: Vec<Vec<u32>> = vec![Vec::new(); count];
                        let mut staged = Vec::new();
                        let o: Vec<edit::Harmony> = old.iter().map(|h| edit::Harmony { key: h.key, input: h.input, zones: h.zones, zone_count: h.zone_count }).collect();
                        let mut n = Vec::new();
                        for i in 0..count {
                            let key = rng.draw(4);
                            let same = old.iter().find(|h| h.key == key);
                            zones[i] = match same {
                                // SAFETY: the zones the list names.
                                Some(s) if rng.chance(60) => unsafe { crate::edit::slice(s.zones, s.zone_count).to_vec() },
                                _ => random_zones(&mut rng),
                            };
                            nodes[i] = some_nodes(&mut rng);
                            let input = match same {
                                Some(s) if rng.chance(70) => s.input,
                                _ => rng.chance(50),
                            };
                            let root = rng.draw(12) as u8;
                            let scale = (1 + 2 * rng.draw(2048)) as u16;
                            staged.push(HarmonyStaged {
                                key,
                                input,
                                root,
                                scale,
                                zones: zones[i].as_ptr(),
                                zone_count: zones[i].len() as u32,
                                nodes: nodes[i].as_ptr(),
                                node_count: nodes[i].len() as u32,
                                ledger: std::ptr::null_mut(),
                                last: std::ptr::null_mut(),
                            });
                            n.push(edit::Harmony { key, input, zones: zones[i].as_ptr(), zone_count: zones[i].len() as u32 });
                        }
                        let mut keep = vec![0i32; n.len()];
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { edit::keep_harmonies(o.as_ptr(), o.len() as u32, n.as_ptr(), n.len() as u32, keep.as_mut_ptr()) };
                        for &x in &keep {
                            if x >= 0 {
                                kept += 1;
                            } else {
                                renewed += 1;
                            }
                            d.add(x);
                        }
                        let before: Vec<_> = old.iter().map(|h| h.ledger).collect();
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { set_harmonies(t, staged.as_ptr(), staged.len() as u32, keep.as_ptr()) };
                        let after: Vec<_> = list(harmonies, t).iter().map(|h| h.ledger).collect();
                        assert!(after.len() == keep.len() && kept_as_said(&before, &after, &keep), "which harmonies kept their ledgers, edit {step}");
                    }
                    12 => {
                        // a plan holds the ledgers; plans are freed oldest first, now and then
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        holds.push_back(unsafe { hold(t) });
                        while holds.len() > 3 || (!holds.is_empty() && rng.chance(20)) {
                            // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                            unsafe { release(holds.pop_front().expect("a hold")) };
                        }
                    }
                    13 => r.swap(0, 1), // a replacement published: the graphs trade places
                    _ => {
                        // a graph renewed (Graph::prepareReplacement), the other and the plans keep their ledgers
                        // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                        unsafe { destroy(t) };
                        // SAFETY: as above.
                        r[g] = unsafe { create() };
                    }
                }
                fold(&mut d, r);
                // How often edits share a ledger between the graphs (carried over, taken over).
                let (x, y) = (list(connections, r[0]), list(connections, r[1]));
                for a in &x {
                    for b in &y {
                        if a.ledger == b.ledger {
                            shared += 1;
                            taken += (a.to != b.to) as usize;
                        }
                    }
                }
            }
            for h in holds {
                // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                unsafe { release(h) };
            }
            for g in 0..2 {
                // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                unsafe { destroy(r[g]) };
                if !saved[g].is_null() {
                    // SAFETY: live graphs, saves and holds made here and used while live, and arrays as long as their counts.
                    unsafe { destroy(saved[g]) };
                }
            }
            if run % 4 == 3 {
                d.end();
            }
        }
        assert!(shared >= 100 && taken >= 20 && kept >= 100 && renewed >= 100, "the random edits no longer share, take over, keep and renew ledgers");
        d.check("engine-graph-notes-diff.digests");
    }
}
