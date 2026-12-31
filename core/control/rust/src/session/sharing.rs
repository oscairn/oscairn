// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0021 slice 3 and RFC 0045: shared instrument instances and the `OSCAIRN_SHARING` policy.

use super::performance::in_room;
use super::{Session, WireKind};
use oscairn_engine_core::context::SoundContext as SharedSoundContext;
use oscairn_engine_core::graph::Host;
use oscairn_engine_core::pool::SoundParameter;
use std::path::Path;
use std::sync::Arc;

const AUDIO_PORT_IS_MAIN: u32 = 1; // sound_context.cpp:62

fn descriptor(host: &Host) -> (String, String, String) {
    host.descriptor(|d| {
        (
            d.path.to_string_lossy().into_owned(),
            d.id.to_string_lossy().into_owned(),
            d.name.to_string_lossy().into_owned(),
        )
    })
}

/// `fs::equivalent`, shared with the Performance loader (performance.cpp:1907-1908).
pub(super) fn same_path(a: &str, b: &str) -> bool {
    super::same_file(Path::new(a), Path::new(b))
}

impl Session {
    /// Session::addInstance, without the automatic sharing in Session::add.
    pub(super) fn add_instance(&mut self, name: &str, path: &str, plugin_id: &str) -> Result<u32, String> {
        let staged = self.staged;
        let id = self.load_instance(name, path, plugin_id)?;
        if let Err(refused) = self.within_budget(id, name) {
            self.staged = staged; // a plugin refused and dropped again stages nothing (addInstance sets staged_ after its budget check)
            return Err(refused);
        }
        Ok(id)
    }

    /// add_instance's plugin loaded as a node, not yet held to the budget.
    pub(super) fn load_instance(&mut self, name: &str, path: &str, plugin_id: &str) -> Result<u32, String> {
        if super::is_self_plugin(plugin_id) {
            return Err(super::SELF_PLUGIN_ERROR.into());
        }
        if !name.is_empty() && self.nodes.values().any(|n| n == name) {
            return Err(format!("duplicate node name: {name}"));
        }
        let resident = || crate::sys::resident_bytes(std::process::id());
        let before = if self.budget().cpu > 0.0 { resident() } else { u64::MAX };
        // One declaring more than is left is refused before it activates (RFC 0025).
        let id = self.graph.add_with_memory(path, plugin_id, self.open_memory_room())?;
        self.nodes.insert(id, name.to_owned());
        if before != u64::MAX {
            // What this process grew by while an in-process plugin loaded is its memory.
            self.budget.loaded_bytes.insert(id, resident().saturating_sub(before));
        }
        self.observe(id);
        self.staged = true;
        Ok(id)
    }

    /// With a budget (RFC 0025), a node just added that takes the Performance past it is dropped again: uncertain figures
    /// open a Performance, never add past the budget.
    pub(super) fn within_budget(&mut self, id: u32, name: &str) -> Result<(), String> {
        if self.budget().cpu <= 0.0 {
            return Ok(());
        }
        let e = self.estimate("")?;
        if e.fits && !e.uncertain {
            self.evict_opportunistic(); // committed memory grew
            return Ok(());
        }
        let plugin = self.graph.node(id).map(|n| descriptor(&n.host).2).unwrap_or_default();
        self.drop_node(id);
        Err(format!("adding {}: the Performance {}", if name.is_empty() { &plugin } else { name }, self.too_much(&e)))
    }

    pub(super) fn observe(&mut self, id: u32) {
        if let Some(node) = self.graph.node(id) {
            let values: Vec<_> = node
                .host
                .parameters(|ps| ps.iter().map(|p| ((id, p.id), node.host.parameter_value(p.id))).collect());
            self.observed.extend(values);
        }
    }

    /// Session::sharingSource: an existing instance of the same plugin with room, when sharing is biased on.
    pub(super) fn sharing_source(&self, path: &str, plugin_id: &str) -> Option<u32> {
        if !Self::shares_parts() {
            return None;
        }
        for &node in self.nodes.keys() {
            let host = &self.graph.node(node)?.host;
            let (other, id, _) = descriptor(host);
            if (!plugin_id.is_empty() && id != plugin_id) || !same_path(&other, path) {
                continue;
            }
            if let Some(context) = host.context() {
                if context.engine.room() != 0 {
                    return Some(node);
                }
            } else {
                if self.off_main(node, host) {
                    continue;
                }
                if SharedSoundContext::lead(host).is_some_and(|engine| engine.room() != 0) {
                    return Some(node);
                }
            }
        }
        None
    }

    fn off_main(&self, node: u32, host: &Host) -> bool {
        let main = host.ports(false, |ps| ps.iter().filter(|p| p.flags & AUDIO_PORT_IS_MAIN != 0).map(|p| p.id).collect::<Vec<_>>());
        self.wires
            .iter()
            .any(|w| w.kind == WireKind::Audio && w.from == node && !main.contains(&w.from_port))
    }

    /// Session::lead: make a plain node the first context of its engine, preserving its main output and wires.
    pub(super) fn lead(&mut self, node: u32) -> Result<Option<Arc<SharedSoundContext>>, String> {
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { return Ok(None) };
        if let Some(context) = host.context() {
            return Ok(Some(context.clone()));
        }
        if self.off_main(node, &host) {
            return Ok(None);
        }
        let Some(engine) = SharedSoundContext::lead(&host) else { return Ok(None) };
        if let Some(loaded) = self.performance.loaded.get(&node) {
            engine.set_build(loaded.build.clone()); // session.cpp:133: the build it opened from, not the file there now
        }
        let context = SharedSoundContext::new(engine, 0, 0, None, false)?;
        self.graph.share(node, Arc::new(Host::Context(context)))?;
        self.performance.loaded.remove(&node); // session.cpp:135: a context is not a free single instance.
        self.staged = true; // session.cpp:112
        Ok(self.graph.node(node).and_then(|n| n.host.context()))
    }

    fn first(&mut self, node: u32) -> Result<(), String> {
        if self.lead(node)?.is_some() {
            return Ok(());
        }
        let name = self.graph.node(node).map(|n| descriptor(&n.host).2).unwrap_or_default();
        Err(format!(
            "{name} cannot share its instance: it needs native sound contexts, an output bus parameter, sounds saved on their own and one sound on every channel"
        ))
    }

    /// Session::shareInstrument, including another engine's spill when the source has no room.
    pub(crate) fn share_instrument(&mut self, name: &str, source: u32) -> Result<u32, String> {
        if !name.is_empty() && self.nodes.values().any(|n| n == name) {
            return Err(format!("duplicate node name: {name}"));
        }
        if self.graph.node(source).is_none() {
            return Err(format!("no node {source}"));
        }
        self.first(source)?;
        let (plugin_path, plugin_id, plugin_name) = self.graph.node(source).map(|n| descriptor(&n.host)).unwrap_or_default();
        let mut engine = self.graph.node(source).and_then(|n| n.host.context()).map(|c| c.engine.clone());
        if engine.as_ref().is_none_or(|e| e.room() == 0) {
            engine = self.nodes.keys().find_map(|&node| {
                if self.performance.leaving.contains(&node) {
                    return None;
                }
                let host = &self.graph.node(node)?.host;
                let context = host.context()?;
                let (path, id, _) = descriptor(host);
                (id == plugin_id && path == plugin_path && context.engine.room() != 0).then(|| context.engine.clone())
            });
        }
        let Some(engine) = engine else {
            let id = self.add_instance(name, &plugin_path, &plugin_id)?;
            self.first(id)?;
            return Ok(id);
        };
        let channel = engine.free_channel().ok_or_else(|| "the shared engine's channel or output bus is taken or missing".to_owned())?;
        let bus = engine.free_bus().ok_or_else(|| "the shared engine's channel or output bus is taken or missing".to_owned())?;
        let patch = [SoundParameter { id: engine.bus_parameter, value: f64::from(bus) }];
        // Its sound may take what the budget leaves (RFC 0025).
        let sound = in_room(&engine.host, self.open_memory_room(), || {
            engine.host.prepare_sound(if name.is_empty() { &plugin_name } else { name }, &patch, "", "", "", "", "")
        })
        .map_err(|f| f.message)?;
        let context = match SharedSoundContext::new(engine.clone(), channel, bus, Some(sound), false) {
            Ok(context) => context,
            Err(error) => {
                let _ = engine.host.discard_sound(sound, false); // session.cpp:197
                return Err(error);
            }
        };
        let id = self.graph.add_host(Arc::new(Host::Context(context)))?;
        self.nodes.insert(id, name.to_owned());
        self.observe(id);
        self.staged = true;
        Ok(id)
    }

    /// The first node of this one's engine, or of its native effect's contexts, that is not leaving.
    pub(super) fn effect_source(&self, node: u32) -> u32 {
        let leaving: Vec<_> = self.performance.leaving.iter().copied().collect();
        self.graph.effect_source(node, &leaving)
    }

    /// The `shared` object in graph.get: the lead node, MIDI channel and output bus.
    pub(crate) fn shared_info(&self, node: u32) -> Option<(u32, u16, u32)> {
        let context = self.graph.node(node)?.host.context()?;
        Some((self.effect_source(node), context.channel, context.bus))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;


    #[test]
    fn failed_share_discards_its_prepared_sound() -> Result<(), String> {
        let Ok(path) = std::env::var("OSCAIRN_TEST_PLUGIN") else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let source = session.add_instance("source", &path, "")?;
        let host = session.graph.node(source).ok_or("source node")?.host.clone();
        let sound = host.prepare_sound("fill", &[], "", "", "", "", "").map_err(|f| f.message)?;
        let mut refused = false;
        for _ in 0..1024 {
            if !host.select_sound(sound, -1).map_err(|f| f.message)? {
                refused = true;
                break;
            }
        }
        assert!(refused, "the plugin's selection queue was filled");
        let before = host.sound_contexts().len();
        assert!(session.share_instrument("shared", source).is_err(), "selection is full");
        assert_eq!(host.sound_contexts().len(), before, "the prepared sound was discarded");
        Ok(())
    }

    #[test]
    fn lead_marks_the_graph_staged_before_a_later_failure() -> Result<(), String> {
        let Ok(path) = std::env::var("OSCAIRN_TEST_PLUGIN") else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let source = session.add_instance("source", &path, "")?;
        session.commit()?;
        assert!(!session.staged());
        // more.rs:297 rejects a sound name longer than 63 bytes, after lead has changed the graph.
        let name = "x".repeat(64);
        assert!(session.share_instrument(&name, source).is_err(), "the long sound name is refused");
        assert!(session.graph.node(source).and_then(|n| n.host.context()).is_some(), "lead ran");
        assert!(session.staged(), "the lead graph change remains staged");
        Ok(())
    }

    #[test]
    fn lead_keeps_the_build_the_instance_opened_from() -> Result<(), String> {
        let Ok(path) = std::env::var("OSCAIRN_TEST_PLUGIN") else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        for (name, opened) in [("opened", "the build it opened from"), ("added", "")] {
            let node = session.add_instance(name, &path, "")?;
            if !opened.is_empty() {
                session.performance.loaded.entry(node).or_default().build = opened.into();
            }
            let context = session.lead(node)?.ok_or("the synth shares its instance")?;
            assert_eq!(context.engine.build(), opened, "session.cpp's lead: {name}");
        }
        Ok(())
    }

    #[test]
    fn a_context_offers_no_effect_contexts() -> Result<(), String> {
        let Ok(path) = std::env::var("OSCAIRN_TEST_EFFECT") else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let node = session.add_instance("delay", &path, "")?;
        let host = session.graph.node(node).ok_or("delay node")?.host.clone();
        assert!(host.effect_resources().is_some(), "the fixture offers effect contexts");
        let engine = oscairn_engine_core::context::Engine::new(host, 99);
        let context = Host::Context(SharedSoundContext::new(engine, 0, 0, Some(1), true)?);
        assert!(context.effect_resources().is_none(), "a sound context lent its engine's effect contexts");
        assert!(context.effect_context().is_err());
        Ok(())
    }

    #[test]
    fn shared_node_snapshots_use_its_values() -> Result<(), String> {
        let Ok(path) = std::env::var("OSCAIRN_TEST_PLUGIN") else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let first = session.add_instance("first", &path, "")?;
        let second = session.share_instrument("second", first)?;
        let first = session.graph.node(first).and_then(|n| n.host.context()).ok_or("first shared context")?;
        let second = session.graph.node(second).and_then(|n| n.host.context()).ok_or("second shared context")?;
        let bus = first.engine.bus_parameter;
        let candidates = first.engine.host.parameters(|ps| {
            ps.iter()
                .filter(|p| p.id != bus && p.flags & clap_sys::ext::params::CLAP_PARAM_IS_READONLY == 0 && p.minimum < p.maximum)
                .map(|p| (p.id, p.minimum, p.maximum))
                .collect::<Vec<_>>()
        });
        let (id, minimum, maximum) = candidates.into_iter().next().ok_or("a writable parameter")?;
        assert!(first.set_parameter(id, minimum));
        assert!(second.set_parameter(id, maximum));
        let root = std::env::temp_dir().join(format!("oscairn-shared-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let saved = root.join("saved");
        Host::Context(first.clone()).save_snapshot(&saved.to_string_lossy()).map_err(|f| f.message)?;
        let text = std::fs::read_to_string(saved.join("snapshot")).map_err(|e| e.to_string())?;
        assert!(text.starts_with("parameters 1\n"), "the node writes its parameter snapshot: {text:?}");
        assert!(first.set_parameter(id, maximum));
        assert!(second.set_parameter(id, maximum));
        Host::Context(second.clone()).load_snapshot(&saved.to_string_lossy()).map_err(|f| f.message)?;
        assert_eq!(second.parameter_value(id), minimum, "load writes the receiving node's values");
        assert_eq!(first.parameter_value(id), maximum, "load does not write another node");
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn shared_snapshot_refusals_and_bus_match_the_cpp() -> Result<(), String> {
        let Ok(path) = std::env::var("OSCAIRN_TEST_PLUGIN") else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let node = session.add_instance("source", &path, "")?;
        session.first(node)?;
        let context = session.graph.node(node).and_then(|n| n.host.context()).ok_or("shared context")?;
        let bus = context.engine.bus_parameter;
        let id = context.engine.host.parameters(|ps| {
            ps.iter().find(|p| p.id != bus && p.flags & clap_sys::ext::params::CLAP_PARAM_IS_READONLY == 0).map(|p| p.id)
        }).ok_or("a writable parameter")?;
        let root = std::env::temp_dir().join(format!("oscairn-shared-snapshot-refusals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cases = vec![
            ("empty", String::new(), "Invalid shared sound snapshot"),
            ("version", "parameters 2\n".to_owned(), "Invalid shared sound snapshot"),
            ("header suffix", "parameters 1x\n".to_owned(), "Shared sound snapshot does not match the plugin"),
            ("unknown", "parameters 1\n4294967295 0\n".to_owned(), "Shared sound snapshot does not match the plugin"),
            ("duplicate", format!("parameters 1\n{id} 0\n{id} 1\n"), "Shared sound snapshot does not match the plugin"),
            ("nonfinite", format!("parameters 1\n{id} nan\n"), "Shared sound snapshot does not match the plugin"),
            ("trailing", format!("parameters 1\n{id} 0 x\n"), "Shared sound snapshot does not match the plugin"),
        ];
        for (name, text, expected) in cases {
            let directory = root.join(name);
            std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
            std::fs::write(directory.join("snapshot"), text).map_err(|e| e.to_string())?;
            let error = Host::Context(context.clone()).load_snapshot(&directory.to_string_lossy()).err().map(|f| f.message);
            assert_eq!(error.as_deref(), Some(expected), "{name}");
        }
        for (name, text) in [("empty valid", "parameters 1\n".to_owned()), ("bus", format!("parameters 1\n{bus} 99\n"))] {
            let directory = root.join(name);
            std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
            std::fs::write(directory.join("snapshot"), text).map_err(|e| e.to_string())?;
            Host::Context(context.clone()).load_snapshot(&directory.to_string_lossy()).map_err(|f| f.message)?;
            assert_eq!(context.parameter_value(bus), f64::from(context.bus), "the bus is not overwritten");
        }
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn parameter_queue_drains_even_when_emit_refuses() -> Result<(), String> {
        let Ok(path) = std::env::var("OSCAIRN_TEST_PLUGIN") else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let node = session.add_instance("source", &path, "")?;
        session.first(node)?;
        let context = session.graph.node(node).and_then(|n| n.host.context()).ok_or("shared context")?;
        context.take_parameters(|_| true); // the constructor's bus event
        let bus = context.engine.bus_parameter;
        let (id, minimum, maximum) = context.engine.host.parameters(|ps| {
            ps.iter()
                .find(|p| p.id != bus && p.flags & clap_sys::ext::params::CLAP_PARAM_IS_READONLY == 0 && p.minimum < p.maximum)
                .map(|p| (p.id, p.minimum, p.maximum))
        }).ok_or("a writable parameter")?;
        assert!(context.set_parameter(id, minimum));
        assert!(context.set_parameter(id, maximum));
        let mut seen = 0;
        context.take_parameters(|_| {
            seen += 1;
            false
        });
        assert_eq!(seen, 2, "emit's result does not retain events");
        let mut remaining = 0;
        context.take_parameters(|_| {
            remaining += 1;
            true
        });
        assert_eq!(remaining, 0, "the queue is empty afterwards");
        Ok(())
    }

    #[test]
    fn later_without_a_sound_is_not_deferred() -> Result<(), String> {
        let Ok(path) = std::env::var("OSCAIRN_TEST_PLUGIN") else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let node = session.add_instance("source", &path, "")?;
        session.first(node)?;
        let context = session.graph.node(node).and_then(|n| n.host.context()).ok_or("shared context")?;
        let sound = context.engine.host.prepare_sound("later", &[], "", "", "", "", "").map_err(|f| f.message)?;
        assert!(context.engine.host.select_sound(sound, 1).map_err(|f| f.message)?);
        let part = session.add_part("Keys", Default::default(), None)?;
        session.insert_into_part(part, 0, node, Default::default())?;
        session.commit()?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        session.service()?;
        let (mut left, mut right) = ([0f32; 256], [0f32; 256]);
        // Apply the queued selection through the safe graph/audio path before constructing the context.
        assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256));
        let later = SharedSoundContext::new(context.engine.clone(), 1, 1, None, true)?;
        later.service();
        assert_ne!(later.sound(), 0, "later && sound is false when no sound was supplied");
        Ok(())
    }

    #[test]
    fn a_node_wired_from_a_non_main_output_port_is_excluded_from_sharing() -> Result<(), String> {
        use oscairn_clap_host::{Descriptor, Instance, Port, StandInPlugin};
        use oscairn_engine_core::graph::GRAPH_OUTPUT;

        let mut session = Session::new(48000.0, 256)?;
        let host = Arc::new(Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor::default(),
            inputs: Vec::new(),
            outputs: vec![
                Port { id: 0, name: std::ffi::CString::new("Main").unwrap(), channels: 2, flags: AUDIO_PORT_IS_MAIN },
                Port { id: 3, name: std::ffi::CString::new("Aux").unwrap(), channels: 2, flags: 0 },
            ],
            note_inputs: 1,
            note_outputs: 0,
            parameters: Vec::new(),
            reason: String::new(),
        })));
        let node = session.graph.add_host(host.clone())?;
        session.nodes.insert(node, "multi".into());
        assert!(!session.off_main(node, &host), "unwired node is not off-main");
        session.connect_ports(super::super::Wire { from: node, from_port: 3, to: GRAPH_OUTPUT, to_port: 0, ..Default::default() })?;
        assert!(session.off_main(node, &host), "a wire leaving a non-main output port marks the node off-main");
        assert!(session.lead(node)?.is_none(), "an off-main node is excluded from sharing");
        Ok(())
    }
}
