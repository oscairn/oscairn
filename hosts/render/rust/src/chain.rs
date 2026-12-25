// SPDX-License-Identifier: AGPL-3.0-or-later
//! A straight chain on the Rust graph (core/engine/src/chain.cpp): each plugin plays the notes and hears the audio of the
//! one before it, the last one with audio heard.

use clap_sys::events::clap_event_transport;
use oscairn_engine_core::graph::{Graph, GraphAudio, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::pool::Host;

pub struct Chain {
    graph: Graph,
    audio: GraphAudio,
    nodes: Vec<u32>,
    last_audio: Option<u32>,
}

impl Chain {
    /// A stereo chain whose plugins render offline.
    pub fn new(rate: f64, block: u32) -> Result<Chain, String> {
        let (mut graph, audio) = Graph::new(rate, block).map_err(|e| e.0)?;
        graph.set_offline(true)?;
        Ok(Chain { graph, audio, nodes: Vec::new(), last_audio: None })
    }

    /// Loads a plugin (its first, with no `id`) at the chain's end; its position.
    pub fn add(&mut self, path: &str, id: &str) -> Result<usize, String> {
        let node = self.graph.add(path, id)?;
        let (notes, hears, sounds) =
            self.host(node).map_or((false, false, false), |h| (h.note_input_ports() > 0, h.ports(true, |p| !p.is_empty()), h.ports(false, |p| !p.is_empty())));
        if notes {
            match self.nodes.last() {
                None => self.graph.connect_notes(GRAPH_INPUT, node, &[]).map_err(|e| e.0)?,
                Some(&before) if self.host(before).is_some_and(|h| h.note_output_ports() > 0) => self.graph.connect_notes(before, node, &[]).map_err(|e| e.0)?,
                Some(_) => {}
            }
        }
        if let (Some(last), true) = (self.last_audio, hears) {
            self.graph.connect_nodes(last, node).map_err(|e| e.0)?;
        }
        if sounds {
            if let Some(last) = self.last_audio.replace(node) {
                self.graph.disconnect_nodes(last, GRAPH_OUTPUT);
            }
            self.graph.connect_nodes(node, GRAPH_OUTPUT).map_err(|e| e.0)?;
        }
        self.nodes.push(node);
        Ok(self.nodes.len() - 1)
    }

    /// One --map, SRC.LANE=DST.PARAM; what it did.
    pub fn map(&mut self, map: &str) -> Result<String, String> {
        let bad = || format!("bad --map {map}");
        let (from, to) = map.split_once('=').ok_or_else(bad)?;
        let (source, lane) = from.split_once('.').ok_or_else(bad)?;
        let (target, wanted) = to.split_once('.').ok_or_else(bad)?;
        let (source, target): (usize, usize) = (source.parse().map_err(|_| bad())?, target.parse().map_err(|_| bad())?);
        let lane: u32 = lane.parse().map_err(|_| bad())?;
        let (Some(&from), Some(&to)) = (self.nodes.get(source), self.nodes.get(target)) else { return Err(bad()) };
        let found = self.host(to).and_then(|h| {
            h.parameters(|ps| ps.iter().find(|p| p.name.to_string_lossy() == wanted || p.id.to_string() == wanted).map(|p| (p.id, p.name.to_string_lossy().into_owned())))
        });
        let (param, name) = found.ok_or_else(|| format!("no parameter {wanted} on {}", self.name(target)))?;
        self.graph.map_param_target(from, lane, to, param).map_err(|e| e.0)?;
        Ok(format!("mapped {} lane {lane} -> {} {name}", self.name(source), self.name(target)))
    }

    /// What was added and mapped plays from the next block.
    pub fn commit(&mut self) -> Result<(), String> {
        self.graph.commit(false).map_err(|e| e.0.to_owned())
    }

    /// `frames` into both channels (silence where they are shorter). False: a plugin reported an error.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], frames: u32, transport: &clap_event_transport) -> bool {
        if left.len().min(right.len()) < frames as usize {
            return false;
        }
        self.audio.begin_block(); // what was committed since
        self.audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], frames, Some(transport), &[], None)
    }

    pub fn name(&self, at: usize) -> String {
        self.at(at).map_or_else(String::new, |h| h.descriptor(|d| d.name.to_string_lossy().into_owned()))
    }
    pub fn id(&self, at: usize) -> String {
        self.at(at).map_or_else(String::new, |h| h.descriptor(|d| d.id.to_string_lossy().into_owned()))
    }
    fn at(&self, at: usize) -> Option<&Host> {
        self.host(*self.nodes.get(at)?)
    }
    fn host(&self, node: u32) -> Option<&Host> {
        Some(&*self.graph.node(node)?.host)
    }
}
