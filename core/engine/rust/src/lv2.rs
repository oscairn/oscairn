// SPDX-License-Identifier: AGPL-3.0-or-later
//! An LV2 plugin in the engine's process, for Rust callers: the LV2 host (core/lv2-host/rust) with the calls Plugin makes.
//! What LV2 has none of answers as the C++ PluginHost's defaults did.
use clap_sys::events::clap_event_transport;
use oscairn_clap_host::event::Event;
use oscairn_clap_host::{oscairn_clap_assets, resolve_store_asset_hashed, state, Descriptor, Failure, Parameter, Port, Statistics};
use oscairn_clap_sys::{
    oscairn_asset_ref_t, oscairn_effect_resources_t, oscairn_item_t, oscairn_memory_t, oscairn_sound_context_info_t, oscairn_sound_parameter_t,
    oscairn_voice_budget_context_t, oscairn_voice_budget_importance_t, oscairn_voice_budget_note_t,
};
pub use oscairn_lv2_host::patch::{FilePath, PropertyInfo, PropertyType, PropertyValue};
use oscairn_lv2_host::clap as lv2;
use oscairn_lv2_host::state_bridge::{AssetError, AssetReference, AssetResolver};
use oscairn_lv2_host::{load_lv2_plugin, Host};
use std::cell::Cell;
use std::ffi::{c_char, CString};

/// The plugins an LV2 bundle offers, as a scan lists them.
pub fn inspect(bundle: &std::path::Path) -> Result<Vec<oscairn_clap_host::discovery::Plugin>, String> {
    let listed = oscairn_lv2_host::discovery::inspect(bundle)?;
    Ok(listed.into_iter().map(|p| oscairn_clap_host::discovery::Plugin { path: p.path, id: p.uri, name: p.name, vendor: p.vendor, features: vec![p.feature.into()], ..Default::default() }).collect())
}

pub struct Lv2Plugin {
    // Dropped before `assets`, which it points to.
    host: Box<Host>,
    assets: Cell<Option<Box<StoreAssets>>>, // the control thread's
    descriptor: Descriptor,
    parameters: Vec<Parameter>,
    inputs: Vec<Port>,
    outputs: Vec<Port>,
    offline: bool,
}

// SAFETY: the callers' threads are plugin_host.h's: one control thread and one audio thread, which call what is theirs below.
// Host keeps the two apart behind &self (its struct says whose each cell is); `assets` is the control thread's.
unsafe impl Send for Lv2Plugin {}
// SAFETY: as above.
unsafe impl Sync for Lv2Plugin {}

// The two hosts' events and transports are clap.h's: one goes to the other as it is.
const _: () = {
    assert!(size_of::<Event>() == size_of::<lv2::Event>() && align_of::<Event>() == align_of::<lv2::Event>());
    assert!(size_of::<clap_event_transport>() == size_of::<lv2::clap_event_transport_t>());
    assert!(align_of::<clap_event_transport>() == align_of::<lv2::clap_event_transport_t>());
};

fn c(s: &str) -> CString {
    CString::new(s).unwrap_or_default()
}

/// The host's asset table (oscairn.assets) as the LV2 state bridge asks it.
struct StoreAssets(oscairn_clap_assets);
impl AssetResolver for StoreAssets {
    fn create(&mut self, path: &[u8]) -> Result<AssetReference, AssetError> {
        let message = |m: &str| AssetError::Message(m.as_bytes().to_vec());
        let Some(create) = self.0.create else { return Err(message("this host has no sound asset store")) };
        let file = CString::new(path).map_err(|_| AssetError::Unknown)?;
        // SAFETY: plain C chars; all zero is every field empty.
        let mut r: oscairn_asset_ref_t = unsafe { std::mem::zeroed() };
        let mut why = vec![0 as c_char; 1024];
        // SAFETY: the store's table, a NUL-terminated file and a buffer of the size given.
        let ok = unsafe { create(self.0.context, file.as_ptr(), &mut r, why.as_mut_ptr(), why.len() as u32) };
        // A field's bytes up to its NUL, or all of it.
        let text = |b: &[c_char]| b.iter().take_while(|&&x| x != 0).map(|&x| x as u8).collect::<Vec<u8>>();
        if !ok {
            return Err(AssetError::Message(text(&why)));
        }
        Ok(AssetReference { library: text(&r.library), path: text(&r.path), sha256: text(&r.sha256), optional: false })
    }
    fn resolve(&mut self, library: &[u8], path: &[u8], sha256: &mut Vec<u8>) -> Result<Vec<u8>, AssetError> {
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let (file, hash) =
            resolve_store_asset_hashed(&self.0, &text(library), &text(path), &text(sha256)).map_err(|m| AssetError::Message(m.into_bytes()))?;
        *sha256 = hash.into_bytes();
        Ok(file.into_bytes())
    }
}

impl Lv2Plugin {
    /// loadLv2Plugin (RustHost.cpp).
    pub fn load(path: &str, id: &str, rate: f64, frames: u32, offline: bool) -> Result<Lv2Plugin, Failure> {
        let mode = if offline { lv2::ProcessingMode::Offline } else { lv2::ProcessingMode::Realtime };
        // shortcut: the default Atom buffer limits, as every host has them; a Session argument when one needs others.
        let host = load_lv2_plugin(path, id, rate, frames, mode, lv2::Lv2BufferLimits::default()).map_err(|m| {
            let invalid = m == "Invalid LV2 host configuration" || m == "Invalid LV2 Atom buffer limits";
            if invalid {
                Failure::invalid(m)
            } else {
                Failure::runtime(m)
            }
        })?;
        let d = host.descriptor();
        let descriptor = Descriptor {
            path: c(&d.path),
            id: c(&d.id),
            name: c(&d.name),
            vendor: c(&d.vendor),
            version: c(&d.version),
            description: c(&d.description),
            features: d.features.iter().map(|f| c(f)).collect(),
            lanes: Vec::new(),
            editor: Default::default(), // oscairn.ui is a CLAP extension
        };
        let parameters = host
            .parameters()
            .iter()
            .map(|p| Parameter {
                id: p.id,
                name: c(&p.name),
                module: c(&p.module),
                minimum: p.minimum,
                maximum: p.maximum,
                default_value: p.default_value,
                flags: p.flags,
                widget: 0,
                priority: 0,
                range_high: u32::MAX, // CLAP_INVALID_ID
                group: 0,
                role: 0,
                view: 0,
                field: 0,
                index: 0,
                algorithms: Vec::new(),
                seconds: Vec::new(),
            })
            .collect();
        let ports = |list: &[lv2::Port]| list.iter().map(|p| Port { id: p.id, name: c(&p.name), channels: p.channels, flags: p.flags }).collect();
        let (inputs, outputs) = (ports(host.input_ports()), ports(host.output_ports()));
        Ok(Lv2Plugin { host, assets: Cell::new(None), descriptor, parameters, inputs, outputs, offline })
    }

    /// The mode it was loaded in, for a pool's later instances.
    pub fn offline(&self) -> bool {
        self.offline
    }
    pub fn descriptor<R>(&self, f: impl FnOnce(&Descriptor) -> R) -> R {
        f(&self.descriptor)
    }
    pub fn parameters<R>(&self, f: impl FnOnce(&[Parameter]) -> R) -> R {
        f(&self.parameters)
    }
    pub fn ports<R>(&self, input: bool, f: impl FnOnce(&[Port]) -> R) -> R {
        f(if input { &self.inputs } else { &self.outputs })
    }
    /// mainAudioPorts: every port of a bus of one or two (LV2 has a port a channel); else ambiguous.
    pub fn main_ports(&self, input: bool) -> Result<Vec<u32>, String> {
        self.host.main_audio_ports(input)
    }
    pub fn note_input_ports(&self) -> u32 {
        self.host.note_input_ports()
    }
    pub fn note_output_ports(&self) -> u32 {
        self.host.note_output_ports()
    }
    pub fn supports_state(&self) -> bool {
        self.host.supports_state()
    }
    pub fn service(&self) {
        self.host.service();
    }
    pub fn set_assets(&self, assets: Option<oscairn_clap_assets>) {
        let mut next = assets.map(|a| Box::new(StoreAssets(a)));
        self.host.set_assets(next.as_deref_mut().map(|a| a as *mut dyn AssetResolver));
        self.assets.set(next); // the host has let go of the old one
    }
    pub fn presets(&self) -> Vec<(String, String)> {
        self.host.presets().into_iter().map(|p| (p.uri, p.name)).collect()
    }
    pub fn load_preset(&self, uri: &str) -> Result<(), Failure> {
        self.host.load_preset(uri).map_err(|m| if m == "Unknown LV2 preset" { Failure::invalid(m) } else { Failure::runtime(m) })
    }
    pub fn properties(&self) -> Vec<PropertyInfo> {
        self.host.properties()
    }
    pub fn set_property(&self, uri: &str, value: &PropertyValue) -> bool {
        self.host.set_property(uri, value)
    }
    pub fn request_property(&self, uri: &str) -> bool {
        self.host.request_property(uri)
    }
    pub fn property_value(&self, uri: &str) -> Option<PropertyValue> {
        self.host.property_value(uri)
    }
    pub fn parameter_value(&self, id: u32) -> f64 {
        self.host.parameter_value(id)
    }
    pub fn parameter_text(&self, id: u32, value: f64) -> Vec<u8> {
        self.host.parameter_text(id, value).into_bytes()
    }
    pub fn set_parameter(&self, id: u32, value: f64) -> bool {
        self.host.set_parameter(id, value)
    }
    pub fn parameter_gesture(&self, id: u32, begin: bool) -> bool {
        self.host.parameter_gesture(id, begin)
    }
    pub fn save_state(&self, directory: &str) -> Result<(), Failure> {
        self.host.save_state(directory).map_err(Failure::runtime)
    }
    pub fn load_state(&self, directory: &str) -> Result<(), Failure> {
        self.host.load_state(directory).map_err(Failure::runtime)
    }
    pub fn save_snapshot(&self, directory: &str) -> Result<(), Failure> {
        let save = self.supports_state().then_some(|d: &str| self.save_state(d));
        state::save_snapshot(directory, &self.parameters, |id| self.host.saved_value(id), save)
    }
    pub fn load_snapshot(&self, directory: &str) -> Result<(), Failure> {
        state::load_snapshot(directory, &self.parameters, false, |d| self.load_state(d), |id, value| self.set_parameter(id, value))
    }
    pub fn asset_dependencies(&self) -> Result<Vec<(String, String, String, bool)>, Failure> {
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        Ok(self.host.asset_dependencies().iter().map(|r| (text(&r.library), text(&r.path), text(&r.sha256), r.optional)).collect())
    }
    pub fn statistics(&self) -> Statistics {
        let s = self.host.statistics();
        Statistics {
            blocks: s.blocks,
            dropped_events: s.dropped_events,
            process_errors: s.process_errors,
            last_microseconds: s.last_microseconds,
            maximum_microseconds: s.maximum_microseconds,
            deadline_misses: s.deadline_misses,
            control_silences: s.control_silences,
            idle_blocks: s.idle_blocks,
            restarts: s.restarts,
            cpu_microseconds: s.cpu_microseconds,
        }
    }

    // ---- The audio thread's ----
    pub fn panic(&self) {
        self.host.panic();
    }
    pub fn output_events(&self) -> &[Event] {
        let events = self.host.output_events();
        // SAFETY: the same 64 bytes, 8-aligned (asserted above).
        unsafe { std::slice::from_raw_parts(events.as_ptr().cast(), events.len()) }
    }
    pub fn output_event_drops(&self) -> u64 {
        self.host.output_event_drops()
    }
    /// # Safety
    /// Its one audio thread; buffers and events as Host.h says.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn process(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        // SAFETY: the caller's; events and transports are the same in both (asserted above); the pointers to outputs are read only.
        unsafe { self.host.process(inputs, ni, outputs.cast_mut(), no, frames, events.cast(), count, transport.cast()) }
    }

    // ---- PluginHost's defaults ----
    pub fn uses_clap_notes(&self, _port: u32) -> bool {
        false
    }
    pub fn takes_sysex(&self) -> bool {
        true
    }
    pub fn emits_sysex(&self) -> bool {
        true
    }
    pub fn sound_context_capacity(&self) -> u32 {
        0
    }
    pub fn has_window(&self) -> bool {
        false
    }
    pub fn prepares_snapshots(&self) -> bool {
        false
    }
    pub fn rings_out(&self) -> bool {
        false
    }
    pub fn context_bus_count(&self) -> u32 {
        0
    }
    pub fn saves_sounds(&self) -> bool {
        false
    }
    pub fn voice_budget(&self) -> bool {
        false
    }
    pub fn honors_volume(&self) -> bool {
        false
    }
    pub fn wants_events(&self) -> u32 {
        3
    }
    pub fn revision(&self) -> u64 {
        0
    }
    pub fn value_rescans(&self) -> u64 {
        u64::MAX // PluginHost::unreportedValues
    }
    pub fn reset(&self) -> bool {
        false
    }
    pub fn reconfigure(&self, _rate: f64, _frames: u32) -> Result<(), Failure> {
        Err(Failure::runtime("Plugin cannot change its sample rate"))
    }
    pub fn set_memory_room(&self, _bytes: u64) {}
    pub fn set_active_outputs(&self, _ports: u64) {}
    pub fn show_window(&self, show: bool, _title: &str) -> Result<(), Failure> {
        if show {
            Err(Failure::runtime("Plugin has no window"))
        } else {
            Ok(())
        }
    }
    pub fn declared_memory(&self) -> Option<oscairn_memory_t> {
        None
    }
    pub fn effect_resources(&self) -> Option<oscairn_effect_resources_t> {
        None
    }
    pub fn send_event(&self, _e: &Event) -> bool {
        false
    }
    pub fn pop_output(&self) -> Option<Event> {
        None
    }
    pub fn has_item_choice(&self) -> bool {
        false
    }
    pub fn set_item(&self, _picker: &str, _type: &str, _item: Option<&oscairn_item_t>) -> Result<(), Failure> {
        Err(Failure::invalid("Plugin does not support item choice"))
    }
    pub fn get_item(&self, _picker: &str) -> Result<Option<(String, String)>, Failure> {
        Ok(None)
    }
    pub fn widget_feed(&self, _name: &str, _known: Option<u32>) -> Option<oscairn_clap_host::FeedValues> {
        None
    }
    pub fn ui_channels(&self) -> Vec<oscairn_clap_host::ui_channel::ChannelStatus> {
        Vec::new()
    }
    pub fn ui_read(&self, _name: &str) -> Option<oscairn_clap_host::ui_channel::Messages> {
        None
    }
    pub fn ui_send(&self, _name: &str, _data: &[u8]) -> Result<(), String> {
        Err(oscairn_clap_host::ui_channel::Refusal::NoChannel.text().into())
    }
    pub fn sound_contexts(&self) -> Vec<oscairn_sound_context_info_t> {
        Vec::new()
    }
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_sound(
        &self,
        _name: &str,
        _values: &[oscairn_sound_parameter_t],
        _state: &str,
        _preset: &str,
        _sfz: &str,
        _library: &str,
        _directory: &str,
    ) -> Result<u32, Failure> {
        Err(Failure::invalid("Plugin has no sound contexts"))
    }
    pub fn select_sound(&self, _id: u32, _channel: i16) -> Result<bool, Failure> {
        Err(Failure::invalid("Plugin has no sound contexts"))
    }
    pub fn choke_retiring(&self) -> bool {
        false
    }
    pub fn prepare_snapshot(&self, _directory: &str) -> Result<[u32; 16], Failure> {
        Err(Failure::invalid("Plugin cannot prepare a snapshot beside its sounds"))
    }
    pub fn save_sound(&self, _id: u32, _directory: &str) -> Result<(), Failure> {
        Err(Failure::invalid("Plugin cannot save one sound on its own"))
    }
    pub fn sound_values(&self, _id: u32) -> Vec<oscairn_sound_parameter_t> {
        Vec::new()
    }
    pub fn asleep(&self) -> bool {
        false
    }
    pub fn was_reset(&self) -> bool {
        false
    }
    pub fn set_voice_limits(&self, _limit: u32, _contexts: &[oscairn_voice_budget_context_t]) {}
    pub fn voice_report(&self) -> (u32, f64, *const oscairn_voice_budget_note_t, u32) {
        (0, 0.0, std::ptr::null(), 0)
    }
    pub fn importance_report(&self) -> (*const oscairn_voice_budget_importance_t, u32) {
        (std::ptr::null(), 0)
    }
}
