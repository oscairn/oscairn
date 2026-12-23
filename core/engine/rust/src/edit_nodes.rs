// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0049 step 1: the graph's node table (graph_edit.h's oscairn_graph_node_edits) in Rust: each node's data in ID
//! order; the plugin hosts stay in the graph's C++ registry under the same IDs. engine-graph-nodes-diff replays
//! against it the answers of the C++ it replaced (graph_nodes_cpp.cpp, recorded before its deletion). Control thread only.

/// graph_edit.h's oscairn_graph_node.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Node {
    id: u32,
    retiring: bool,
    audio_inputs: u32,
    audio_outputs: u32,
    group: u64,
}

/// The table, kept sorted by ID.
pub struct Nodes(Vec<Node>);

impl Nodes {
    fn find(&self, id: u32) -> Result<usize, usize> {
        self.0.binary_search_by_key(&id, |n| n.id)
    }
    fn at(&self, id: u32) -> Option<&Node> {
        self.find(id).ok().map(|i| &self.0[i])
    }
    fn put(&mut self, node: Node) {
        match self.find(node.id) {
            Ok(i) => self.0[i] = node,
            Err(i) => self.0.insert(i, node),
        }
    }
}

unsafe extern "C" fn create() -> *mut Nodes {
    Box::into_raw(Box::new(Nodes(Vec::new())))
}
unsafe extern "C" fn destroy(t: *mut Nodes) {
    // SAFETY: made by create, destroyed once.
    drop(unsafe { Box::from_raw(t) });
}
unsafe extern "C" fn put(t: *mut Nodes, node: *const Node) {
    // SAFETY: the caller passes a live table and node.
    unsafe { (*t).put(*node) }
}
unsafe extern "C" fn erase(t: *mut Nodes, id: u32) {
    // SAFETY: a live table.
    let t = unsafe { &mut *t };
    if let Ok(i) = t.find(id) {
        t.0.remove(i);
    }
}
unsafe extern "C" fn set_retiring(t: *mut Nodes, id: u32, retiring: bool) {
    // SAFETY: a live table.
    let t = unsafe { &mut *t };
    if let Ok(i) = t.find(id) {
        t.0[i].retiring = retiring;
    }
}
unsafe extern "C" fn get(t: *const Nodes, id: u32, out: *mut Node) -> bool {
    // SAFETY: a live table and somewhere to write.
    match unsafe { (*t).at(id) } {
        Some(n) => {
            // SAFETY: `out` is somewhere to write (above).
            unsafe { *out = *n };
            true
        }
        None => false,
    }
}
unsafe extern "C" fn list(t: *const Nodes, data: *mut *const Node) -> u32 {
    // SAFETY: a live table and somewhere to write.
    let t = unsafe { &*t };
    // SAFETY: `data` is somewhere to write (above).
    unsafe { *data = t.0.as_ptr() };
    t.0.len() as u32
}
unsafe extern "C" fn carry_over(t: *mut Nodes, current: *const Nodes, ids: *const u32, count: u32) {
    // SAFETY: live tables; `ids` holds `count` IDs, each in `current` (graph.cpp checks).
    let (t, current) = unsafe { (&mut *t, &*current) };
    // SAFETY: `ids` holds `count` IDs (above).
    for &id in unsafe { crate::edit::slice(ids, count) } {
        let mut n = *current.at(id).expect("a carried-over node is in the current graph");
        n.retiring = false;
        t.put(n);
    }
}
unsafe extern "C" fn effect_source(t: *const Nodes, id: u32, except: *const u32, count: u32) -> u32 {
    // SAFETY: a live table with `id` in it; `except` holds `count` IDs.
    let (t, except) = unsafe { (&*t, crate::edit::slice(except, count)) };
    let group = t.at(id).expect("the node is there").group;
    t.0.iter().find(|n| n.group == group && !except.contains(&n.id)).map_or(id, |n| n.id)
}

/// graph_edit.h's oscairn_graph_node_edits.
#[repr(C)]
pub struct NodeEdits {
    create: unsafe extern "C" fn() -> *mut Nodes,
    destroy: unsafe extern "C" fn(*mut Nodes),
    put: unsafe extern "C" fn(*mut Nodes, *const Node),
    erase: unsafe extern "C" fn(*mut Nodes, u32),
    set_retiring: unsafe extern "C" fn(*mut Nodes, u32, bool),
    get: unsafe extern "C" fn(*const Nodes, u32, *mut Node) -> bool,
    list: unsafe extern "C" fn(*const Nodes, *mut *const Node) -> u32,
    carry_over: unsafe extern "C" fn(*mut Nodes, *const Nodes, *const u32, u32),
    effect_source: unsafe extern "C" fn(*const Nodes, u32, *const u32, u32) -> u32,
}

#[no_mangle]
pub static rust_graph_node_edits: NodeEdits =
    NodeEdits { create, destroy, put, erase, set_retiring, get, list, carry_over, effect_source };

/// engine-graph-nodes-diff: random edits on two node tables (a current graph and its replacement) held to the digests
/// recorded from the C++ it replaced; after every edit both tables are folded whole, every field, and every answer.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::digests::{Digests, Rng};

    fn listed(t: *const Nodes) -> Vec<Node> {
        let mut data = std::ptr::null();
        // SAFETY: a live table, somewhere to write; the list is copied before the next change.
        unsafe {
            let n = list(t, &mut data);
            crate::edit::slice(data, n).to_vec()
        }
    }
    fn fold_node(d: &mut Digests, n: &Node) {
        d.add(n.id);
        d.add(n.retiring);
        d.add(n.audio_inputs);
        d.add(n.audio_outputs);
        d.add(n.group);
    }
    fn fold(d: &mut Digests, t: *const Nodes) {
        let l = listed(t);
        d.add(l.len() as u32);
        for n in &l {
            fold_node(d, n);
        }
    }

    #[test]
    fn nodes_replay_the_recorded_digests() {
        let mut rng = Rng::new();
        let mut d = Digests::new();
        let (mut carried, mut sources, mut foreign) = (0usize, 0usize, 0usize);
        for run in 0..400 {
            // SAFETY: made by create; destroyed once, at the run's end (or when renewed).
            let mut r = unsafe { [create(), create()] };
            for step in 0..200 {
                let g = if rng.chance(30) { 1 } else { 0 };
                let op = rng.draw(8);
                let (t, other) = (r[g], r[1 - g]);
                match op {
                    0 | 1 => {
                        let id = 1 + rng.draw(12);
                        let retiring = rng.chance(20);
                        let audio_inputs = rng.draw(9);
                        let audio_outputs = rng.draw(9);
                        let high = rng.draw(3) as u64; // groups alike in their low 32 bits: all 64 count (they are addresses)
                        let group = high << 32 | (1 + rng.draw(4)) as u64;
                        // SAFETY: a live table and node.
                        unsafe { put(t, &Node { id, retiring, audio_inputs, audio_outputs, group }) };
                    }
                    2 => {
                        let id = 1 + rng.draw(13);
                        // SAFETY: a live table.
                        unsafe { erase(t, id) };
                    }
                    3 => {
                        let id = 1 + rng.draw(13);
                        let on = rng.chance(50);
                        // SAFETY: a live table.
                        unsafe { set_retiring(t, id, on) };
                    }
                    4 => {
                        let id = 1 + rng.draw(13);
                        let mut a = Node { id: 0, retiring: false, audio_inputs: 0, audio_outputs: 0, group: 0 };
                        // SAFETY: a live table and somewhere to write.
                        let x = unsafe { get(t, id, &mut a) };
                        assert!(!x || a.id == id, "gets, step {step}");
                        d.add(x);
                        if x {
                            fold_node(&mut d, &a);
                        }
                    }
                    5 => {
                        let mut ids = Vec::new();
                        for n in listed(other) {
                            let mut x = n;
                            // SAFETY: a live table and somewhere to write.
                            if !unsafe { get(t, n.id, &mut x) } && rng.chance(50) {
                                ids.push(n.id);
                            }
                        }
                        carried += ids.len();
                        // SAFETY: live tables; each ID is in `other`.
                        unsafe { carry_over(t, other, ids.as_ptr(), ids.len() as u32) };
                    }
                    6 => {
                        let l = listed(t);
                        if !l.is_empty() {
                            let id = l[rng.draw(l.len() as u32) as usize].id;
                            let mut except = Vec::new();
                            for n in &l {
                                if rng.chance(40) {
                                    except.push(n.id);
                                }
                            }
                            if rng.chance(20) {
                                except.push(1 + rng.draw(13));
                            }
                            // SAFETY: a live table with `id` in it.
                            let a = unsafe { effect_source(t, id, except.as_ptr(), except.len() as u32) };
                            d.add(a);
                            sources += 1;
                            foreign += (a != id) as usize;
                        }
                    }
                    _ => {
                        r.swap(0, 1);
                        if rng.chance(50) {
                            // SAFETY: the old table is freed once, and replaced.
                            unsafe {
                                destroy(r[1]);
                                r[1] = create();
                            }
                        }
                    }
                }
                for t in r {
                    assert!(listed(t).windows(2).all(|w| w[0].id < w[1].id), "the order, step {step}");
                }
                fold(&mut d, r[0]);
                fold(&mut d, r[1]);
            }
            for t in r {
                // SAFETY: each table is destroyed once.
                unsafe { destroy(t) };
            }
            if run % 4 == 3 {
                d.end();
            }
        }
        assert!(carried >= 1000 && sources >= 1000 && foreign >= 300, "too little coverage ({carried} carried, {sources} sources, {foreign} elsewhere)");
        d.check("engine-graph-nodes-diff.digests");
    }
}
