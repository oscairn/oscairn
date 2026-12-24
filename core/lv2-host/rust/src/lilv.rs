// SPDX-License-Identifier: AGPL-3.0-or-later
//! The LV2/Lilv C declarations the host calls (`lilv/lilv.h`, `lv2/*.h`), with the same struct
//! layouts and the inline `lilv_instance_*` helpers implemented against the instance struct.
#![allow(non_camel_case_types, non_snake_case)]

use crate::state_bridge::{LilvInstance, LV2_Feature, LV2_State_Interface};
use std::os::raw::{c_char, c_int, c_uint, c_void};

pub type LilvWorld = c_void;
pub type LilvPlugin = c_void;
pub type LilvPluginClass = c_void;
pub type LilvPort = c_void;
pub type LilvNode = c_void;
pub type LilvPlugins = c_void;
pub type LilvNodes = c_void;
pub type LilvIter = c_void;
pub type LilvState = c_void;
pub type LV2_URID = u32;
pub type LV2_Handle = *mut c_void;

#[repr(C)]
pub struct LV2_URID_Map {
    pub handle: *mut c_void,
    pub map: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> LV2_URID>,
}

#[repr(C)]
pub struct LV2_URID_Unmap {
    pub handle: *mut c_void,
    pub unmap: Option<unsafe extern "C" fn(*mut c_void, LV2_URID) -> *const c_char>,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LV2_Options_Option {
    pub context: u32,
    pub subject: u32,
    pub key: u32,
    pub size: u32,
    pub type_: u32,
    pub value: *const c_void,
}

/// `LV2_Atom`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct LV2_Atom {
    pub size: u32,
    pub type_: u32,
}

/// `LV2_Atom_Sequence_Body`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct LV2_Atom_Sequence_Body {
    pub unit: u32,
    pub pad: u32,
}

/// `LV2_Atom_Sequence`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct LV2_Atom_Sequence {
    pub atom: LV2_Atom,
    pub body: LV2_Atom_Sequence_Body,
}

/// `LV2_Atom_Event`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct LV2_Atom_Event {
    pub frames: i64,
    pub body: LV2_Atom,
}

/// `LV2_Atom_Property_Body`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct LV2_Atom_Property_Body {
    pub key: u32,
    pub context: u32,
    pub value: LV2_Atom,
}

pub type LilvGetPortValueFunc = unsafe extern "C" fn(*const c_char, *mut c_void, *mut u32, *mut u32) -> *const c_void;
pub type LilvSetPortValueFunc = unsafe extern "C" fn(*const c_char, *mut c_void, *const c_void, u32, u32);

/// `LV2_State_Make_Path` (`lv2/state/state.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LV2_State_Make_Path {
    pub handle: *mut c_void,
    pub make_path: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char>,
}

/// `LV2_State_Free_Path` (`lv2/state/state.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LV2_State_Free_Path {
    pub handle: *mut c_void,
    pub free_path: Option<unsafe extern "C" fn(*mut c_void, *mut c_char)>,
}

extern "C" {
    pub fn free(ptr: *mut c_void);
}

extern "C" {
    pub fn lilv_world_new() -> *mut LilvWorld;
    pub fn lilv_world_free(world: *mut LilvWorld);
    pub fn lilv_world_load_bundle(world: *mut LilvWorld, bundle_uri: *const LilvNode);
    pub fn lilv_world_get_all_plugins(world: *const LilvWorld) -> *const LilvPlugins;
    pub fn lilv_world_get(world: *mut LilvWorld, subject: *const LilvNode, predicate: *const LilvNode, object: *const LilvNode) -> *mut LilvNode;
    pub fn lilv_world_load_resource(world: *mut LilvWorld, resource: *const LilvNode) -> c_int;
    pub fn lilv_new_uri(world: *mut LilvWorld, uri: *const c_char) -> *mut LilvNode;
    pub fn lilv_new_file_uri(world: *mut LilvWorld, host: *const c_char, path: *const c_char) -> *mut LilvNode;
    pub fn lilv_node_free(value: *mut LilvNode);
    pub fn lilv_node_as_string(value: *const LilvNode) -> *const c_char;
    pub fn lilv_node_as_uri(value: *const LilvNode) -> *const c_char;
    pub fn lilv_node_as_float(value: *const LilvNode) -> f32;
    pub fn lilv_node_is_uri(value: *const LilvNode) -> bool;
    pub fn lilv_node_is_float(value: *const LilvNode) -> bool;
    pub fn lilv_node_is_int(value: *const LilvNode) -> bool;
    pub fn lilv_plugins_size(collection: *const LilvPlugins) -> c_uint;
    pub fn lilv_plugins_begin(collection: *const LilvPlugins) -> *mut LilvIter;
    pub fn lilv_plugins_next(collection: *const LilvPlugins, i: *mut LilvIter) -> *mut LilvIter;
    pub fn lilv_plugins_is_end(collection: *const LilvPlugins, i: *mut LilvIter) -> bool;
    pub fn lilv_plugins_get(collection: *const LilvPlugins, i: *mut LilvIter) -> *const LilvPlugin;
    pub fn lilv_plugins_get_by_uri(plugins: *const LilvPlugins, uri: *const LilvNode) -> *const LilvPlugin;
    pub fn lilv_plugin_verify(plugin: *const LilvPlugin) -> bool;
    pub fn lilv_plugin_get_uri(plugin: *const LilvPlugin) -> *const LilvNode;
    pub fn lilv_plugin_get_class(plugin: *const LilvPlugin) -> *const LilvPluginClass;
    pub fn lilv_plugin_class_get_uri(class: *const LilvPluginClass) -> *const LilvNode;
    pub fn lilv_plugin_get_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    pub fn lilv_plugin_get_author_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    pub fn lilv_plugin_get_num_ports(plugin: *const LilvPlugin) -> u32;
    pub fn lilv_plugin_get_port_by_index(plugin: *const LilvPlugin, index: u32) -> *const LilvPort;
    pub fn lilv_plugin_get_required_features(plugin: *const LilvPlugin) -> *mut LilvNodes;
    pub fn lilv_plugin_get_value(plugin: *const LilvPlugin, predicate: *const LilvNode) -> *mut LilvNodes;
    pub fn lilv_plugin_get_related(plugin: *const LilvPlugin, type_: *const LilvNode) -> *mut LilvNodes;
    pub fn lilv_plugin_instantiate(plugin: *const LilvPlugin, sample_rate: f64, features: *const *const LV2_Feature) -> *mut LilvInstance;
    pub fn lilv_instance_free(instance: *mut LilvInstance);
    pub fn lilv_port_is_a(plugin: *const LilvPlugin, port: *const LilvPort, port_class: *const LilvNode) -> bool;
    pub fn lilv_port_has_property(plugin: *const LilvPlugin, port: *const LilvPort, property: *const LilvNode) -> bool;
    pub fn lilv_port_supports_event(plugin: *const LilvPlugin, port: *const LilvPort, event_type: *const LilvNode) -> bool;
    pub fn lilv_port_get_symbol(plugin: *const LilvPlugin, port: *const LilvPort) -> *const LilvNode;
    pub fn lilv_port_get_name(plugin: *const LilvPlugin, port: *const LilvPort) -> *mut LilvNode;
    pub fn lilv_port_get_range(plugin: *const LilvPlugin, port: *const LilvPort, def: *mut *mut LilvNode, min: *mut *mut LilvNode, max: *mut *mut LilvNode);
    pub fn lilv_port_get_value(plugin: *const LilvPlugin, port: *const LilvPort, predicate: *const LilvNode) -> *mut LilvNodes;
    pub fn lilv_port_get(plugin: *const LilvPlugin, port: *const LilvPort, predicate: *const LilvNode) -> *mut LilvNode;
    pub fn lilv_nodes_free(collection: *mut LilvNodes);
    pub fn lilv_nodes_size(collection: *const LilvNodes) -> c_uint;
    pub fn lilv_nodes_begin(collection: *const LilvNodes) -> *mut LilvIter;
    pub fn lilv_nodes_get(collection: *const LilvNodes, i: *mut LilvIter) -> *const LilvNode;
    pub fn lilv_nodes_next(collection: *const LilvNodes, i: *mut LilvIter) -> *mut LilvIter;
    pub fn lilv_nodes_is_end(collection: *const LilvNodes, i: *mut LilvIter) -> bool;
    pub fn lilv_nodes_contains(nodes: *const LilvNodes, value: *const LilvNode) -> bool;
    pub fn lilv_state_new_from_world(world: *mut LilvWorld, map: *mut LV2_URID_Map, node: *const LilvNode) -> *mut LilvState;
    pub fn lilv_state_new_from_file(world: *mut LilvWorld, map: *mut LV2_URID_Map, subject: *const LilvNode, path: *const c_char) -> *mut LilvState;
    pub fn lilv_state_new_from_instance(
        plugin: *const LilvPlugin,
        instance: *mut LilvInstance,
        map: *mut LV2_URID_Map,
        scratch_dir: *const c_char,
        copy_dir: *const c_char,
        link_dir: *const c_char,
        save_dir: *const c_char,
        get_value: Option<LilvGetPortValueFunc>,
        user_data: *mut c_void,
        flags: u32,
        features: *const *const LV2_Feature,
    ) -> *mut LilvState;
    pub fn lilv_state_free(state: *mut LilvState);
    pub fn lilv_state_get_plugin_uri(state: *const LilvState) -> *const LilvNode;
    pub fn lilv_state_get_num_properties(state: *const LilvState) -> c_uint;
    pub fn lilv_state_restore(
        state: *const LilvState,
        instance: *mut LilvInstance,
        set_value: Option<LilvSetPortValueFunc>,
        user_data: *mut c_void,
        flags: u32,
        features: *const *const LV2_Feature,
    );
    pub fn lilv_state_save(
        world: *mut LilvWorld,
        map: *mut LV2_URID_Map,
        unmap: *mut LV2_URID_Unmap,
        state: *const LilvState,
        uri: *const c_char,
        dir: *const c_char,
        filename: *const c_char,
    ) -> c_int;
}

/// `lilv_instance_get_handle` (`lilv.h:1900`, inline).
///
/// # Safety
/// `instance` must be null or a valid pointer to a `LilvInstance`.
pub unsafe fn instance_get_handle(instance: *mut LilvInstance) -> *mut c_void {
    if instance.is_null() {
        return std::ptr::null_mut();
    }
    (*instance).lv2_handle
}

/// `lilv_instance_connect_port` (`lilv.h:1916`, inline).
///
/// # Safety
/// `instance` must be null or a valid `LilvInstance` pointer, and `data_location` must be valid
/// for the plugin's port `port_index`.
pub unsafe fn instance_connect_port(instance: *mut LilvInstance, port_index: u32, data_location: *mut c_void) {
    if instance.is_null() {
        return;
    }
    let descriptor = (*instance).lv2_descriptor;
    if descriptor.is_null() {
        return;
    }
    if let Some(connect_port) = (*descriptor).connect_port {
        connect_port((*instance).lv2_handle, port_index, data_location);
    }
}

/// `lilv_instance_activate` (`lilv.h:1932`, inline).
///
/// # Safety
/// `instance` must be null or a valid pointer to a `LilvInstance`.
pub unsafe fn instance_activate(instance: *mut LilvInstance) {
    if instance.is_null() {
        return;
    }
    let descriptor = (*instance).lv2_descriptor;
    if descriptor.is_null() {
        return;
    }
    if let Some(activate) = (*descriptor).activate {
        activate((*instance).lv2_handle);
    }
}

/// `lilv_instance_run` (`lilv.h:1946`, inline).
///
/// # Safety
/// `instance` must be null or a valid, activated `LilvInstance` with connected ports for
/// `sample_count` frames.
pub unsafe fn instance_run(instance: *mut LilvInstance, sample_count: u32) {
    if instance.is_null() {
        return;
    }
    let descriptor = (*instance).lv2_descriptor;
    if descriptor.is_null() {
        return;
    }
    if let Some(run) = (*descriptor).run {
        run((*instance).lv2_handle, sample_count);
    }
}

/// `lilv_instance_deactivate` (`lilv.h:1958`, inline).
///
/// # Safety
/// `instance` must be null or a valid pointer to a `LilvInstance`.
pub unsafe fn instance_deactivate(instance: *mut LilvInstance) {
    if instance.is_null() {
        return;
    }
    let descriptor = (*instance).lv2_descriptor;
    if descriptor.is_null() {
        return;
    }
    if let Some(deactivate) = (*descriptor).deactivate {
        deactivate((*instance).lv2_handle);
    }
}

/// `lilv_instance_get_extension_data` (`lilv.h:1972`, inline).
///
/// # Safety
/// `instance` must be null or a valid `LilvInstance` pointer, and `uri` must be a valid
/// NUL-terminated C string.
pub unsafe fn instance_get_extension_data(instance: *const LilvInstance, uri: *const c_char) -> *const c_void {
    if instance.is_null() {
        return std::ptr::null();
    }
    let descriptor = (*instance).lv2_descriptor;
    if descriptor.is_null() {
        return std::ptr::null();
    }
    if let Some(extension_data) = (*descriptor).extension_data {
        extension_data(uri)
    } else {
        std::ptr::null()
    }
}

/// The LV2 state interface pointer for an instance, or null.
///
/// # Safety
/// `instance` must be null or a valid pointer to a `LilvInstance`.
pub unsafe fn instance_state_interface(instance: *const LilvInstance) -> *const LV2_State_Interface {
    instance_get_extension_data(instance, c"http://lv2plug.in/ns/ext/state#interface".as_ptr()).cast()
}

/// The URI strings the host maps and compares (the LV2 headers' `#define` values).
pub mod uri {
    pub const ATOM__ATOM_PORT: &str = "http://lv2plug.in/ns/ext/atom#AtomPort";
    pub const ATOM__BLANK: &str = "http://lv2plug.in/ns/ext/atom#Blank";
    pub const ATOM__BOOL: &str = "http://lv2plug.in/ns/ext/atom#Bool";
    pub const ATOM__BUFFER_TYPE: &str = "http://lv2plug.in/ns/ext/atom#bufferType";
    pub const ATOM__CHUNK: &str = "http://lv2plug.in/ns/ext/atom#Chunk";
    pub const ATOM__DOUBLE: &str = "http://lv2plug.in/ns/ext/atom#Double";
    pub const ATOM__FLOAT: &str = "http://lv2plug.in/ns/ext/atom#Float";
    pub const ATOM__FRAME_TIME: &str = "http://lv2plug.in/ns/ext/atom#frameTime";
    pub const ATOM__INT: &str = "http://lv2plug.in/ns/ext/atom#Int";
    pub const ATOM__LONG: &str = "http://lv2plug.in/ns/ext/atom#Long";
    pub const ATOM__PATH: &str = "http://lv2plug.in/ns/ext/atom#Path";
    pub const ATOM__STRING: &str = "http://lv2plug.in/ns/ext/atom#String";
    pub const ATOM__OBJECT: &str = "http://lv2plug.in/ns/ext/atom#Object";
    pub const ATOM__SEQUENCE: &str = "http://lv2plug.in/ns/ext/atom#Sequence";
    pub const BUF_SIZE__BOUNDED_BLOCK_LENGTH: &str = "http://lv2plug.in/ns/ext/buf-size#boundedBlockLength";
    pub const BUF_SIZE__MAX_BLOCK_LENGTH: &str = "http://lv2plug.in/ns/ext/buf-size#maxBlockLength";
    pub const BUF_SIZE__MIN_BLOCK_LENGTH: &str = "http://lv2plug.in/ns/ext/buf-size#minBlockLength";
    pub const BUF_SIZE__SEQUENCE_SIZE: &str = "http://lv2plug.in/ns/ext/buf-size#sequenceSize";
    pub const CORE__AUDIO_PORT: &str = "http://lv2plug.in/ns/lv2core#AudioPort";
    pub const CORE__CONNECTION_OPTIONAL: &str = "http://lv2plug.in/ns/lv2core#connectionOptional";
    pub const CORE__CONTROL_PORT: &str = "http://lv2plug.in/ns/lv2core#ControlPort";
    pub const CORE__IN_PLACE_BROKEN: &str = "http://lv2plug.in/ns/lv2core#inPlaceBroken";
    pub const CORE__INPUT_PORT: &str = "http://lv2plug.in/ns/lv2core#InputPort";
    pub const CORE__INTEGER: &str = "http://lv2plug.in/ns/lv2core#integer";
    pub const CORE__OUTPUT_PORT: &str = "http://lv2plug.in/ns/lv2core#OutputPort";
    pub const CORE__SAMPLE_RATE: &str = "http://lv2plug.in/ns/lv2core#sampleRate";
    pub const CORE__TOGGLED: &str = "http://lv2plug.in/ns/lv2core#toggled";
    pub const MIDI__MIDI_EVENT: &str = "http://lv2plug.in/ns/ext/midi#MidiEvent";
    pub const OPTIONS__OPTIONS: &str = "http://lv2plug.in/ns/ext/options#options";
    pub const OPTIONS__REQUIRED_OPTION: &str = "http://lv2plug.in/ns/ext/options#requiredOption";
    pub const PARAMETERS__SAMPLE_RATE: &str = "http://lv2plug.in/ns/ext/parameters#sampleRate";
    pub const PATCH__GET: &str = "http://lv2plug.in/ns/ext/patch#Get";
    pub const PATCH__MESSAGE: &str = "http://lv2plug.in/ns/ext/patch#Message";
    pub const PATCH__READABLE: &str = "http://lv2plug.in/ns/ext/patch#readable";
    pub const PATCH__SET: &str = "http://lv2plug.in/ns/ext/patch#Set";
    pub const PRESETS__PRESET: &str = "http://lv2plug.in/ns/ext/presets#Preset";
    pub const RESIZE_PORT__MINIMUM_SIZE: &str = "http://lv2plug.in/ns/ext/resize-port#minimumSize";
    pub const RDFS__LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
    pub const RDFS__RANGE: &str = "http://www.w3.org/2000/01/rdf-schema#range";
    pub const STATE__FREE_PATH: &str = "http://lv2plug.in/ns/ext/state#freePath";
    pub const STATE__LOAD_DEFAULT_STATE: &str = "http://lv2plug.in/ns/ext/state#loadDefaultState";
    pub const STATE__MAKE_PATH: &str = "http://lv2plug.in/ns/ext/state#makePath";
    pub const STATE__STATE: &str = "http://lv2plug.in/ns/ext/state#state";
    pub const TIME__BAR: &str = "http://lv2plug.in/ns/ext/time#bar";
    pub const TIME__BAR_BEAT: &str = "http://lv2plug.in/ns/ext/time#barBeat";
    pub const TIME__BEAT: &str = "http://lv2plug.in/ns/ext/time#beat";
    pub const TIME__BEATS_PER_BAR: &str = "http://lv2plug.in/ns/ext/time#beatsPerBar";
    pub const TIME__BEAT_UNIT: &str = "http://lv2plug.in/ns/ext/time#beatUnit";
    pub const TIME__BEATS_PER_MINUTE: &str = "http://lv2plug.in/ns/ext/time#beatsPerMinute";
    pub const TIME__FRAME: &str = "http://lv2plug.in/ns/ext/time#frame";
    pub const TIME__POSITION: &str = "http://lv2plug.in/ns/ext/time#Position";
    pub const TIME__SPEED: &str = "http://lv2plug.in/ns/ext/time#speed";
    pub const URID__MAP: &str = "http://lv2plug.in/ns/ext/urid#map";
    pub const URID__UNMAP: &str = "http://lv2plug.in/ns/ext/urid#unmap";
    pub const WORKER__INTERFACE: &str = "http://lv2plug.in/ns/ext/worker#interface";
    pub const WORKER__SCHEDULE: &str = "http://lv2plug.in/ns/ext/worker#schedule";
}

/// An owned `LilvNode` (the C++'s `own(lilv_new_uri(...))`).
pub struct OwnedNode(pub *mut LilvNode);
impl OwnedNode {
    /// Create an owned URI node in `world`.
    ///
    /// # Safety
    /// `world` must be a valid pointer to a `LilvWorld`.
    pub unsafe fn uri(world: *mut LilvWorld, value: &str) -> Self {
        let text = std::ffi::CString::new(value).unwrap_or_default();
        OwnedNode(lilv_new_uri(world, text.as_ptr()))
    }
    pub fn as_ptr(&self) -> *const LilvNode {
        self.0 as *const LilvNode
    }
}
impl Drop for OwnedNode {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { lilv_node_free(self.0) };
        }
    }
}

/// An owned `LilvNodes` collection.
pub struct OwnedNodes(pub *mut LilvNodes);
impl OwnedNodes {
    pub fn as_ptr(&self) -> *const LilvNodes {
        self.0 as *const LilvNodes
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_null() || unsafe { lilv_nodes_size(self.0) == 0 }
    }
    /// The collection's nodes in order, as a Vec of borrowed pointers.
    pub fn items(&self) -> Vec<*const LilvNode> {
        let mut out = Vec::new();
        if self.0.is_null() {
            return out;
        }
        unsafe {
            let mut i = lilv_nodes_begin(self.0);
            while !lilv_nodes_is_end(self.0, i) {
                out.push(lilv_nodes_get(self.0, i));
                i = lilv_nodes_next(self.0, i);
            }
        }
        out
    }
}
impl Drop for OwnedNodes {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { lilv_nodes_free(self.0) };
        }
    }
}

/// An owned `LilvState`.
pub struct OwnedState(pub *mut LilvState);
impl Drop for OwnedState {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { lilv_state_free(self.0) };
        }
    }
}

/// `text(const LilvNode*)` (`Host.cpp:43`): the node's string, or empty for null.
///
/// # Safety
/// `node` must be null or a valid pointer to a `LilvNode`.
pub unsafe fn node_text(node: *const LilvNode) -> String {
    if node.is_null() {
        return String::new();
    }
    let text = lilv_node_as_string(node);
    if text.is_null() {
        return String::new();
    }
    std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned()
}

/// `lilv_node_as_uri` as a byte string (for the patch property URI).
///
/// # Safety
/// `node` must be null or a valid pointer to a `LilvNode`.
pub unsafe fn node_uri(node: *const LilvNode) -> Vec<u8> {
    if node.is_null() {
        return Vec::new();
    }
    let uri = lilv_node_as_uri(node);
    if uri.is_null() {
        return Vec::new();
    }
    std::ffi::CStr::from_ptr(uri).to_bytes().to_vec()
}
