// SPDX-License-Identifier: AGPL-3.0-or-later
//! The plugins an LV2 bundle offers, from its metadata alone: no plugin code is loaded.
use crate::host::cstring;
use crate::lilv::*;
use std::path::Path;

/// A plugin of a bundle, as a scan lists it.
pub struct Listed {
    pub path: String,
    pub uri: String,
    pub name: String,
    pub vendor: String,
    /// The CLAP feature that says what it is: instrument, audio-effect or note-effect.
    pub feature: &'static str,
}

struct World(*mut LilvWorld);
impl Drop for World {
    fn drop(&mut self) {
        // SAFETY: the world this made; the nodes made in it are dropped before it.
        unsafe { lilv_world_free(self.0) };
    }
}

pub fn inspect(bundle: &Path) -> Result<Vec<Listed>, String> {
    let path = std::fs::canonicalize(bundle).map_err(|e| format!("cannot open {}: {e}", bundle.display()))?.to_string_lossy().into_owned();
    // SAFETY: lilv's calls, on one thread, with the world alive throughout; the pointers it lends are not kept.
    unsafe {
        let world = World(lilv_world_new());
        if world.0.is_null() {
            return Err("Cannot create LV2 discovery world".into());
        }
        let folder = OwnedNode(lilv_new_file_uri(world.0, std::ptr::null(), cstring(&format!("{path}/")).as_ptr()));
        lilv_world_load_bundle(world.0, folder.as_ptr());
        let [audio, input, output] = [uri::CORE__AUDIO_PORT, uri::CORE__INPUT_PORT, uri::CORE__OUTPUT_PORT].map(|u| OwnedNode::uri(world.0, u));
        let plugins = lilv_world_get_all_plugins(world.0);
        let mut listed = Vec::new();
        let mut at = lilv_plugins_begin(plugins);
        while !lilv_plugins_is_end(plugins, at) {
            let plugin = lilv_plugins_get(plugins, at);
            at = lilv_plugins_next(plugins, at);
            if !lilv_plugin_verify(plugin) {
                return Err("Invalid LV2 plugin metadata".into());
            }
            let has_audio = |way: &OwnedNode| {
                (0..lilv_plugin_get_num_ports(plugin)).any(|i| {
                    let port = lilv_plugin_get_port_by_index(plugin, i);
                    lilv_port_is_a(plugin, port, audio.as_ptr()) && lilv_port_is_a(plugin, port, way.as_ptr())
                })
            };
            let text = |uri: Vec<u8>| String::from_utf8_lossy(&uri).into_owned();
            let own = text(node_uri(lilv_plugin_get_uri(plugin)));
            let (name, author) = (OwnedNode(lilv_plugin_get_name(plugin)), OwnedNode(lilv_plugin_get_author_name(plugin)));
            let kind = text(node_uri(lilv_plugin_class_get_uri(lilv_plugin_get_class(plugin))));
            let feature = match (has_audio(&input), has_audio(&output)) {
                _ if kind == "http://lv2plug.in/ns/lv2core#InstrumentPlugin" => "instrument",
                (true, true) => "audio-effect",
                (false, true) => "instrument",
                (_, false) => "note-effect",
            };
            listed.push(Listed {
                path: path.clone(),
                name: if name.0.is_null() { own.clone() } else { node_text(name.as_ptr()) },
                vendor: node_text(author.as_ptr()),
                uri: own,
                feature,
            });
        }
        if listed.is_empty() {
            return Err("No LV2 plugins in bundle".into());
        }
        Ok(listed)
    }
}
