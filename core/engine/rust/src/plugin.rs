// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin instance as the graph and PreparedInstrument hold it (plugin_host.h's PluginHost): in the engine's process (the
//! CLAP host's Instance, ClapHost) or in a worker process (the worker host's face, RustWorkerHost), where the placement
//! policy puts it (loadPlugin), or an LV2 plugin in the engine's process (lv2.rs; only in a build with the lv2 feature). Each
//! call is the Instance's, answered by the worker's node for a plugin in a worker.
use crate::worker_host::GroupRoute;
use crate::worker_host::face::{load_in_worker, placement_policy, WorkerPlugin};
#[cfg(feature = "lv2")]
use crate::lv2::Lv2Plugin;
use crate::PlacementMode;
use clap_sys::events::clap_event_transport;
use clap_sys::ext::audio_ports::CLAP_AUDIO_PORT_IS_MAIN;
use oscairn_clap_host::event::Event;
use oscairn_clap_host::{oscairn_clap_assets, Descriptor, Failure, Instance, Parameter, Port, Statistics};
use oscairn_clap_sys::{
    oscairn_effect_resources_t, oscairn_memory_t, oscairn_sound_context_info_t, oscairn_sound_parameter_t, oscairn_voice_budget_context_t,
    oscairn_voice_budget_importance_t, oscairn_voice_budget_note_t,
};
use oscairn_clap_host::discovery::{index_presets_with_helper, Scan};
use oscairn_clap_host::preset_uri;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

/// What PluginHost::mainAudioPorts throws.
pub(crate) const NO_MAIN_BUS: &str = "No unambiguous main audio bus; specify port/channel routes";

pub enum Plugin {
    Clap(Instance),
    Worker(Box<WorkerPlugin>),
    #[cfg(feature = "lv2")]
    Lv2(Box<Lv2Plugin>),
}
impl From<Instance> for Plugin {
    fn from(i: Instance) -> Plugin {
        Plugin::Clap(i)
    }
}

/// The newest write to a build, or to anything in its bundle: its binary may change inside it.
fn newest(path: &Path) -> Option<SystemTime> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let inside = meta.is_dir().then(|| std::fs::read_dir(path).ok()).flatten();
    inside.into_iter().flatten().flatten().filter_map(|e| newest(&e.path())).chain(meta.modified().ok()).max()
}

type Listing = Arc<OnceLock<Result<Scan, String>>>;
/// scanPluginPresets: one listing per binary as it is now (its path and newest write), the failures of a helper that ran
/// included: a hung provider costs one helper timeout, not one per caller or refresh.
// shortcut: preset files added to a plugin's folders show once its binary changes or the engine restarts; key on the folders too if that matters.
static LISTINGS: Mutex<BTreeMap<(String, Option<SystemTime>), Listing>> = Mutex::new(BTreeMap::new());

pub(crate) fn scan_presets(path: &str, id: &str) -> Result<Vec<(String, String)>, Failure> {
    let refused = |why: String| Failure::runtime(format!("Presets not listed: {why}"));
    let helper = placement_policy().scan;
    if helper.is_empty() {
        return Err(refused("no plugin scan helper is configured".into()));
    }
    let key = (path.to_owned(), newest(Path::new(path)));
    let mut listings = LISTINGS.lock().unwrap_or_else(PoisonError::into_inner);
    let listing = match listings.get(&key) {
        Some(listing) => listing.clone(),
        None => {
            // Off the caller's thread, which is the engine's control thread: it never waits on a provider. The scan's own
            // 15 s bounds the helper, and a hung provider dies with it.
            let listing = Listing::default();
            let (to, binary) = (listing.clone(), path.to_owned());
            std::thread::Builder::new()
                .spawn(move || {
                    let _ = to.set(index_presets_with_helper(helper.as_ref(), binary.as_ref(), Duration::from_secs(15)));
                })
                .map_err(|e| refused(format!("cannot start the listing: {e}")))?;
            listings.insert(key.clone(), listing.clone());
            listing
        }
    };
    match listing.get() {
        None => Err(Failure::runtime("Presets are being listed; ask again")),
        Some(Err(why)) => {
            if why.starts_with("Cannot ") {
                listings.remove(&key); // the helper never started: said once, then asked again
            }
            Err(refused(why.clone()))
        }
        Some(Ok(scan)) => {
            let presets = scan.plugins.iter().filter(|p| p.id == id).flat_map(|p| &p.presets);
            Ok(presets.map(|q| (preset_uri(q.kind, &q.location, &q.load_key), q.name.clone())).collect())
        }
    }
}

macro_rules! each {
    ($self:ident, $h:ident => $e:expr) => {
        match $self {
            Plugin::Clap($h) => $e,
            Plugin::Worker($h) => $e,
            #[cfg(feature = "lv2")]
            Plugin::Lv2($h) => $e,
        }
    };
}

impl Plugin {
    /// loadPlugin: a CLAP plugin in a worker where the placement policy says (its worker set, the plugin placed there),
    /// else in this process; an LV2 bundle always here.
    pub fn load(path: &str, id: &str, rate: f64, frames: u32, offline: bool, memory_room: u64, assets: Option<oscairn_clap_assets>) -> Result<Plugin, Failure> {
        if path.contains('\0') || id.contains('\0') {
            oscairn_clap_host::note_plugin_load();
            return Err(Failure::invalid("Plugin path and ID must not contain NUL bytes"));
        }
        let mut source = std::path::Path::new(path).components().collect::<std::path::PathBuf>();
        if source.file_name().is_none() {
            source.pop();
        }
        if source.extension().is_some_and(|e| e == "lv2") {
            oscairn_clap_host::note_plugin_load();
            #[cfg(feature = "lv2")]
            return Lv2Plugin::load(path, id, rate, frames, offline).map(|p| Plugin::Lv2(Box::new(p)));
            #[cfg(not(feature = "lv2"))]
            return Err(Failure::runtime("LV2 support is disabled; build with -DOSCAIRN_LV2=ON"));
        }
        let policy = placement_policy();
        if !policy.worker.is_empty() && policy.placement(id) == PlacementMode::Worker {
            oscairn_clap_host::note_plugin_load();
            // Loaded in real time's workers, which its mode may go back to, and share.
            let worker = load_in_worker(&policy, path, id, rate, frames, false, memory_room, assets)?;
            if offline {
                worker.set_offline(true)?;
            }
            return Ok(Plugin::Worker(Box::new(worker)));
        }
        Instance::load_with_assets(path, id, rate, frames, offline, memory_room, assets).map(Plugin::Clap)
    }
    pub fn worker(&self) -> Option<&WorkerPlugin> {
        match self {
            Plugin::Worker(w) => Some(w),
            _ => None,
        }
    }
    pub fn in_worker(&self) -> bool {
        self.worker().is_some()
    }

    pub fn failure(&self) -> String {
        match self {
            Plugin::Clap(h) => h.failure().to_owned(),
            Plugin::Worker(w) => w.failure(),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(_) => String::new(),
        }
    }
    pub fn descriptor<R>(&self, f: impl FnOnce(&Descriptor) -> R) -> R {
        each!(self, h => h.descriptor(f))
    }
    pub fn parameters<R>(&self, f: impl FnOnce(&[Parameter]) -> R) -> R {
        each!(self, h => h.parameters(f))
    }
    pub fn ports<R>(&self, input: bool, f: impl FnOnce(&[Port]) -> R) -> R {
        each!(self, h => h.ports(input, f))
    }
    /// PluginHost::mainAudioPorts: the port flagged main, else the only one; an LV2 plugin's one or two. Else why not.
    pub fn main_ports(&self, input: bool) -> Result<Vec<u32>, String> {
        #[cfg(feature = "lv2")]
        if let Plugin::Lv2(h) = self {
            return h.main_ports(input);
        }
        self.ports(input, |p| p.iter().find(|p| p.flags & CLAP_AUDIO_PORT_IS_MAIN != 0).or(if p.len() == 1 { p.first() } else { None }).map(|p| vec![p.id]))
            .ok_or_else(|| NO_MAIN_BUS.to_owned())
    }
    /// The plugin's LV2 host, for what only LV2 has (properties).
    #[cfg(feature = "lv2")]
    pub fn lv2(&self) -> Option<&Lv2Plugin> {
        match self {
            Plugin::Lv2(h) => Some(h),
            _ => None,
        }
    }
    pub fn note_input_ports(&self) -> u32 {
        each!(self, h => h.note_input_ports())
    }
    pub fn note_output_ports(&self) -> u32 {
        each!(self, h => h.note_output_ports())
    }
    pub fn uses_clap_notes(&self, port: u32) -> bool {
        each!(self, h => h.uses_clap_notes(port))
    }
    pub fn takes_sysex(&self) -> bool {
        each!(self, h => h.takes_sysex())
    }
    pub fn emits_sysex(&self) -> bool {
        each!(self, h => h.emits_sysex())
    }
    pub fn supports_state(&self) -> bool {
        each!(self, h => h.supports_state())
    }
    pub fn sound_context_capacity(&self) -> u32 {
        each!(self, h => h.sound_context_capacity())
    }
    pub fn has_window(&self) -> bool {
        each!(self, h => h.has_window())
    }
    pub fn prepares_snapshots(&self) -> bool {
        each!(self, h => h.prepares_snapshots())
    }
    /// The mode it was loaded in (ProcessingMode::Offline).
    pub fn offline(&self) -> bool {
        each!(self, h => h.offline())
    }
    pub fn rings_out(&self) -> bool {
        each!(self, h => h.rings_out())
    }
    pub fn context_bus_count(&self) -> u32 {
        each!(self, h => h.context_bus_count())
    }
    pub fn saves_sounds(&self) -> bool {
        each!(self, h => h.saves_sounds())
    }
    pub fn voice_budget(&self) -> bool {
        each!(self, h => h.voice_budget())
    }
    pub fn honors_volume(&self) -> bool {
        each!(self, h => h.honors_volume())
    }
    pub fn wants_events(&self) -> u32 {
        each!(self, h => h.wants_events())
    }
    pub fn revision(&self) -> u64 {
        each!(self, h => h.revision())
    }
    pub fn value_rescans(&self) -> u64 {
        each!(self, h => h.value_rescans())
    }
    pub fn service(&self) {
        each!(self, h => h.service())
    }
    pub fn reset(&self) -> bool {
        each!(self, h => h.reset())
    }
    pub fn reconfigure(&self, rate: f64, frames: u32) -> Result<(), Failure> {
        each!(self, h => h.reconfigure(rate, frames))
    }
    /// Offline rendering or real time from the next block on.
    // shortcut: an LV2 plugin keeps the mode it was loaded in, its work beside the audio thread's still in real time offline;
    // when a bounce through one is wrong, its worker must change modes while attached.
    pub fn set_offline(&self, offline: bool) -> Result<(), Failure> {
        match self {
            Plugin::Clap(h) => h.set_offline(offline),
            Plugin::Worker(w) => w.set_offline(offline),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(_) => Ok(()),
        }
    }
    pub fn set_memory_room(&self, bytes: u64) {
        each!(self, h => h.set_memory_room(bytes))
    }
    pub fn set_active_outputs(&self, ports: u64) {
        each!(self, h => h.set_active_outputs(ports))
    }
    pub fn set_assets(&self, assets: Option<oscairn_clap_assets>) {
        match self {
            Plugin::Clap(h) => h.set_assets(assets),
            // The worker's requests are answered from the resolver the table is over (face.rs's answer), its list from the table's items.
            Plugin::Worker(w) => w.set_assets(assets),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(h) => h.set_assets(assets),
        }
    }
    pub fn show_window(&self, show: bool, title: &str) -> Result<(), Failure> {
        each!(self, h => h.show_window(show, title))
    }
    pub fn declared_memory(&self) -> Option<oscairn_memory_t> {
        each!(self, h => h.declared_memory())
    }
    pub fn effect_resources(&self) -> Option<oscairn_effect_resources_t> {
        each!(self, h => h.effect_resources())
    }
    pub fn effect_context(&self) -> Result<Plugin, Failure> {
        match self {
            Plugin::Clap(h) => h.effect_context().map(Plugin::Clap),
            Plugin::Worker(w) => w.effect_context().map(|c| Plugin::Worker(Box::new(c))),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(_) => Err(Failure::runtime("Plugin has no native effect contexts")),
        }
    }
    /// RFC 0005: a CLAP plugin's through the isolated scan helper where one is configured; without one, a plugin already
    /// running in this process is indexed here too. A stand-in has none.
    pub fn presets(&self) -> Result<Vec<(String, String)>, Failure> {
        match self {
            Plugin::Clap(h) if h.failure().is_empty() && !placement_policy().scan.is_empty() => {
                h.descriptor(|d| scan_presets(&d.path.to_string_lossy(), &d.id.to_string_lossy()))
            }
            Plugin::Clap(h) => Ok(h.presets()),
            Plugin::Worker(w) => w.presets(),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(h) => Ok(h.presets()),
        }
    }
    pub fn parameter_value(&self, id: u32) -> f64 {
        each!(self, h => h.parameter_value(id))
    }
    pub fn parameter_text(&self, id: u32, value: f64) -> Vec<u8> {
        each!(self, h => h.parameter_text(id, value))
    }
    pub fn set_parameter(&self, id: u32, value: f64) -> bool {
        each!(self, h => h.set_parameter(id, value))
    }
    pub fn parameter_gesture(&self, id: u32, begin: bool) -> bool {
        each!(self, h => h.parameter_gesture(id, begin))
    }
    pub fn send_event(&self, e: &Event) -> bool {
        each!(self, h => h.send_event(e))
    }
    pub fn pop_output(&self) -> Option<Event> {
        each!(self, h => h.pop_output())
    }
    pub fn save_state(&self, directory: &str) -> Result<(), Failure> {
        each!(self, h => h.save_state(directory))
    }
    pub fn load_state(&self, directory: &str) -> Result<(), Failure> {
        each!(self, h => h.load_state(directory))
    }
    pub fn save_snapshot(&self, directory: &str) -> Result<(), Failure> {
        each!(self, h => h.save_snapshot(directory))
    }
    pub fn load_snapshot(&self, directory: &str) -> Result<(), Failure> {
        each!(self, h => h.load_snapshot(directory))
    }
    pub fn load_preset(&self, uri: &str) -> Result<(), Failure> {
        each!(self, h => h.load_preset(uri))
    }
    pub fn asset_dependencies(&self) -> Result<Vec<(String, String, String, bool)>, Failure> {
        each!(self, h => h.asset_dependencies())
    }
    pub fn has_item_choice(&self) -> bool {
        each!(self, h => h.has_item_choice())
    }
    pub fn set_item(&self, picker: &str, type_: &str, item: Option<&oscairn_clap_sys::oscairn_item_t>) -> Result<(), Failure> {
        each!(self, h => h.set_item(picker, type_, item))
    }
    pub fn get_item(&self, picker: &str) -> Result<Option<(String, String)>, Failure> {
        each!(self, h => h.get_item(picker))
    }
    pub fn widget_feed(&self, name: &str, known: Option<u32>) -> Option<oscairn_clap_host::FeedValues> {
        each!(self, h => h.widget_feed(name, known))
    }
    /// oscairn.ui-channel (RFC 0048): the channels with their counters.
    pub fn ui_channels(&self) -> Vec<oscairn_clap_host::ui_channel::ChannelStatus> {
        each!(self, h => h.ui_channels())
    }
    /// What a UI is given from a channel to it now. None: no such channel (or a worker late to answer).
    pub fn ui_read(&self, name: &str) -> Option<oscairn_clap_host::ui_channel::Messages> {
        each!(self, h => h.ui_read(name))
    }
    pub fn ui_send(&self, name: &str, data: &[u8]) -> Result<(), String> {
        match self {
            Plugin::Clap(h) => h.ui_send(name, data).map_err(|e| e.text().into()),
            Plugin::Worker(h) => h.ui_send(name, data),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(h) => h.ui_send(name, data),
        }
    }
    pub fn sound_contexts(&self) -> Vec<oscairn_sound_context_info_t> {
        each!(self, h => h.sound_contexts())
    }
    pub fn try_sound_contexts(&self) -> Result<Vec<oscairn_sound_context_info_t>, Failure> {
        match self {
            Plugin::Clap(h) => Ok(h.sound_contexts()),
            Plugin::Worker(h) => h.try_sound_contexts(),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(h) => Ok(h.sound_contexts()),
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_sound(
        &self,
        name: &str,
        values: &[oscairn_sound_parameter_t],
        state: &str,
        preset: &str,
        sfz: &str,
        library: &str,
        directory: &str,
    ) -> Result<u32, Failure> {
        each!(self, h => h.prepare_sound(name, values, state, preset, sfz, library, directory))
    }
    pub fn select_sound(&self, id: u32, channel: i16) -> Result<bool, Failure> {
        each!(self, h => h.select_sound(id, channel))
    }
    /// A worker's node passes `cut_tail` on (WorkerHost::discardSound); the in-process host has none to pass.
    pub fn discard_sound(&self, id: u32, cut_tail: bool) -> Result<bool, Failure> {
        match self {
            Plugin::Clap(h) => h.discard_sound(id),
            Plugin::Worker(w) => w.discard_sound(id, cut_tail),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(_) => Err(Failure::invalid("Plugin has no sound contexts")),
        }
    }
    pub fn choke_retiring(&self) -> bool {
        each!(self, h => h.choke_retiring())
    }
    pub fn prepare_snapshot(&self, directory: &str) -> Result<[u32; 16], Failure> {
        each!(self, h => h.prepare_snapshot(directory))
    }
    pub fn save_sound(&self, id: u32, directory: &str) -> Result<(), Failure> {
        each!(self, h => h.save_sound(id, directory))
    }
    pub fn sound_values(&self, id: u32) -> Vec<oscairn_sound_parameter_t> {
        each!(self, h => h.sound_values(id))
    }
    pub fn statistics(&self) -> Statistics {
        each!(self, h => h.statistics())
    }

    // ---- The audio thread's ----
    pub fn panic(&self) {
        each!(self, h => h.panic())
    }
    pub fn output_events(&self) -> &[Event] {
        each!(self, h => h.output_events())
    }
    pub fn output_event_drops(&self) -> u64 {
        each!(self, h => h.output_event_drops())
    }
    pub fn asleep(&self) -> bool {
        each!(self, h => h.asleep())
    }
    pub fn was_reset(&self) -> bool {
        each!(self, h => h.was_reset())
    }
    pub fn set_voice_limits(&self, limit: u32, contexts: &[oscairn_voice_budget_context_t]) {
        each!(self, h => h.set_voice_limits(limit, contexts))
    }
    pub fn voice_report(&self) -> (u32, f64, *const oscairn_voice_budget_note_t, u32) {
        each!(self, h => h.voice_report())
    }
    pub fn importance_report(&self) -> (*const oscairn_voice_budget_importance_t, u32) {
        each!(self, h => h.importance_report())
    }
    /// # Safety
    /// Its one audio thread; buffers and events as Instance::process.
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
        // SAFETY: the caller's.
        each!(self, h => unsafe { h.process(inputs, ni, outputs, no, frames, events, count, transport) })
    }

    // ---- PluginHost's defaults for a plugin in this process, the worker's answers for one in a worker ----
    pub fn resident_bytes(&self) -> u64 {
        self.worker().map_or(0, WorkerPlugin::resident_bytes)
    }
    pub fn cpu_seconds(&self) -> f64 {
        self.worker().map_or(0.0, WorkerPlugin::cpu_seconds)
    }
    pub fn lane(&self) -> *const c_void {
        self.worker().map_or(std::ptr::null(), WorkerPlugin::lane)
    }
    pub fn groupable(&self) -> bool {
        self.worker().is_some_and(WorkerPlugin::groupable)
    }
    pub fn one_block_late(&self) -> bool {
        self.worker().is_some_and(WorkerPlugin::one_block_late)
    }
    pub fn events_kept(&self) -> bool {
        self.worker().is_some_and(WorkerPlugin::events_kept)
    }
    pub fn handed(&self) -> bool {
        self.worker().is_some_and(WorkerPlugin::handed)
    }
    pub fn missed_blocks(&self) -> u64 {
        self.worker().map_or(0, WorkerPlugin::missed_blocks)
    }
    pub fn rest(&self, frames: u32) -> bool {
        self.worker().is_some_and(|w| w.rest(frames))
    }
    /// The block's CPU time and its wait, -1 each where unknown (an in-process plugin's).
    pub fn block_times(&self) -> (f32, f32) {
        self.worker().map_or((-1.0, -1.0), WorkerPlugin::block_times)
    }
    pub fn block_microseconds(&self) -> f64 {
        match self {
            Plugin::Clap(h) => h.statistics().last_microseconds,
            Plugin::Worker(w) => w.block_microseconds(),
            #[cfg(feature = "lv2")]
            Plugin::Lv2(h) => h.statistics().last_microseconds,
        }
    }
    /// A block started on a worker, its result taken by finish_process; false where it renders in process() instead.
    /// # Safety
    /// As process; the buffers stay the block's until finish_process.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn start_process(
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
        // SAFETY: the caller's.
        self.worker().is_some_and(|w| unsafe { w.start_process(inputs, ni, outputs, no, frames, events, count, transport) })
    }
    pub fn finish_process(&self) -> bool {
        self.worker().is_some_and(WorkerPlugin::finish_process)
    }
    /// # Safety
    /// As WorkerPlugin::start_grouped.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn start_grouped(
        &self,
        routes: &[GroupRoute],
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        // SAFETY: the caller's.
        self.worker().is_some_and(|w| unsafe { w.start_grouped(routes, inputs, ni, outputs, no, frames, events, count, transport) })
    }
}
