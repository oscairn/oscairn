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
            unsafe { *out = *n };
            true
        }
        None => false,
    }
}
unsafe extern "C" fn list(t: *const Nodes, data: *mut *const Node) -> u32 {
    // SAFETY: a live table and somewhere to write.
    let t = unsafe { &*t };
    unsafe { *data = t.0.as_ptr() };
    t.0.len() as u32
}
unsafe extern "C" fn carry_over(t: *mut Nodes, current: *const Nodes, ids: *const u32, count: u32) {
    // SAFETY: live tables; `ids` holds `count` IDs, each in `current` (graph.cpp checks).
    let (t, current) = unsafe { (&mut *t, &*current) };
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
