// SPDX-License-Identifier: AGPL-3.0-or-later
//! PreparedInstrument (core/engine/src/PreparedInstrument.cpp): a pool of up to eight plugin instances behind one graph
//! host for a plain instrument (no audio input, audio output, 1 to 16 note inputs, no note output, no native sound
//! contexts). Each slot owns a `NoteRoute` ledger, per-channel selection routes new notes on the audio thread with no
//! allocations or locks, and snapshots store the pool ("pool 1", each slot's name and inner snapshot, per-channel
//! selection) in the exact layout the C++ reads and writes.

use crate::plugin::Plugin;
use crate::event::{Event, CORE_SPACE, GESTURE_BEGIN, GESTURE_END, MIDI, NOTE_CHOKE, NOTE_END, NOTE_ID, NOTE_ON, NOTE_SIZE, PARAM_MOD, PARAM_NOTE, PARAM_VALUE};
use crate::route::{NoteRoute, Slot};
use clap_sys::events::clap_event_transport;
use clap_sys::ext::params::CLAP_PARAM_IS_READONLY;
use oscairn_clap_host::state::{self, Bundle};
use oscairn_clap_host::{
    oscairn_clap_assets, oscairn_clap_statistics, Descriptor, Failure, Parameter, Port, Statistics,
};
use oscairn_clap_sys::{
    oscairn_effect_resources_t, oscairn_memory_t, oscairn_sound_context_info_t,
    oscairn_sound_parameter_t, oscairn_voice_budget_context_t, oscairn_voice_budget_importance_t,
    oscairn_voice_budget_note_t,
};
use std::cell::UnsafeCell;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Arc;
use crate::context::SoundContext;

pub use oscairn_clap_sys::oscairn_sound_parameter_t as SoundParameter;

/// PreparedInstrument's slot capacity.
pub const CAPACITY: usize = 8;
/// kick::clap::Host::maxProcessEvents: a graph block's notes plus its beat and harmony.
const EVENT_CAPACITY: usize = 2 * 512 + 1 + 32;
/// Bounded retired-plan queue capacity (BoundedQueue<Plan*, 32>).
const RETIRED_CAPACITY: usize = 32;
const CLAP_INVALID_ID: u32 = u32::MAX;

/// kick::clap::Statistics{}: every count 0.
pub fn no_statistics() -> oscairn_clap_statistics {
    // SAFETY: plain old data, all zeros valid.
    unsafe { std::mem::zeroed() }
}

/// Whether `PreparedInstrument` wraps this plugin (PreparedInstrument.cpp's preparedInstrument).
pub fn should_pool(h: &Plugin) -> bool {
    let inputs = h.ports(true, <[_]>::len);
    let outputs = h.ports(false, <[_]>::len);
    h.failure().is_empty()
        && h.sound_context_capacity() == 0
        && inputs == 0
        && outputs != 0
        && (1..=16).contains(&h.note_input_ports())
        && h.note_output_ports() == 0
}

/// A graph node's host: a plugin instance, a prepared pool, or one sound context of a shared engine.
pub enum Host {
    Direct(Plugin),
    Pool(Box<PreparedInstrument>),
    Context(std::sync::Arc<SoundContext>),
}

impl Host {
    /// Wrap a plain instrument in a `PreparedInstrument` pool when it qualifies (PreparedInstrument.cpp's
    /// `preparedInstrument`); otherwise keep it direct.
    pub fn wrap(instance: impl Into<Plugin>, rate: f64, frames: u32) -> Host {
        let instance = instance.into();
        if should_pool(&instance) {
            Host::Pool(Box::new(PreparedInstrument::new(instance, rate, frames)))
        } else {
            Host::Direct(instance)
        }
    }

    /// Keep an instance direct without wrapping (used for stand-ins and plugins already held directly).
    pub fn direct(instance: impl Into<Plugin>) -> Host {
        Host::Direct(instance.into())
    }

    pub fn is_pooled(&self) -> bool {
        matches!(self, Host::Pool(_))
    }

    /// The per-node sound context, when this host is one context of a shared engine.
    pub fn context(&self) -> Option<Arc<SoundContext>> {
        match self {
            Host::Context(c) => Some(c.clone()),
            _ => None,
        }
    }

    /// Borrowed form for the audio thread: no `Arc` clone or refcount operation.
    pub fn context_ref(&self) -> Option<&SoundContext> {
        match self {
            Host::Context(c) => Some(c),
            _ => None,
        }
    }

    /// Whether the plugin runs in a worker process (RFC 0010): a pool's, as its first instance.
    pub fn in_worker(&self) -> bool {
        match self {
            Host::Direct(h) => h.in_worker(),
            Host::Pool(p) => p.base().in_worker(),
            Host::Context(c) => c.engine.host.in_worker(),
        }
    }

    /// Its share of its worker's memory (0 in the engine's process); a pool's instances' together.
    pub fn resident_bytes(&self) -> u64 {
        match self {
            Host::Direct(h) => h.resident_bytes(),
            Host::Pool(p) => p.ctrl().desired.instances.iter().flatten().map(|s| s.host.resident_bytes()).sum(),
            Host::Context(c) => if c.leads() { c.engine.host.resident_bytes() } else { 0 },
        }
    }

    /// The CPU time of its worker processes, its share (0 in the engine's process); a pool's instances' together.
    pub fn cpu_seconds(&self) -> f64 {
        match self {
            Host::Direct(h) => h.cpu_seconds(),
            Host::Pool(p) => p.ctrl().desired.instances.iter().flatten().map(|s| s.host.cpu_seconds()).sum(),
            Host::Context(c) => if c.leads() { c.engine.host.cpu_seconds() } else { 0.0 },
        }
    }

    /// PluginHost::workers: every plugin in a worker this node renders through, each once (its own, or a pool's
    /// instances). Control thread.
    pub fn workers(&self) -> Vec<&crate::WorkerPlugin> {
        match self {
            Host::Direct(h) => h.worker().into_iter().collect(),
            Host::Pool(p) => p.ctrl().desired.instances.iter().flatten().filter_map(|s| s.host.worker()).collect(),
            Host::Context(c) => c.engine.host.workers(),
        }
    }

    /// The worker's audio thread it renders on (PluginHost::lane), a pool's its first instance's; null in this process.
    pub fn lane(&self) -> *const std::ffi::c_void {
        match self {
            Host::Direct(h) => h.lane(),
            Host::Pool(p) => p.base().lane(),
            Host::Context(c) => c.engine.host.lane(),
        }
    }

    /// The plugin in a worker it is, not a pool's.
    pub fn as_worker(&self) -> Option<&crate::WorkerPlugin> {
        match self {
            Host::Direct(h) => h.worker(),
            Host::Pool(_) => None,
            Host::Context(c) => c.engine.host.as_worker(),
        }
    }

    /// RFC 0045's plugin groups: a plugin in a worker that renders its block in the block (not a pool's).
    pub fn groupable(&self) -> bool {
        match self {
            Host::Direct(h) => h.groupable(),
            Host::Pool(_) => false,
            Host::Context(c) => c.engine.host.groupable(), // Graph::compile uses the engine host's renders
        }
    }

    /// RFC 0045's extra block: its blocks rendered a block late; a pool's as its first instance's when it was made.
    pub fn one_block_late(&self) -> bool {
        match self {
            Host::Direct(h) => h.one_block_late(),
            Host::Pool(p) => p.late,
            Host::Context(c) => c.engine.host.one_block_late(),
        }
    }

    /// Every field kick::clap::Statistics has: a worker's own, a pool's summed as PreparedInstrument::statistics, an
    /// in-process plugin's with no worker's counts.
    pub fn worker_statistics(&self) -> oscairn_clap_statistics {
        fn of(h: &Plugin) -> oscairn_clap_statistics {
            if let Some(w) = h.worker() {
                return w.worker_statistics();
            }
            let v = h.statistics();
            // SAFETY: plain old data, all zeros valid.
            let mut s: oscairn_clap_statistics = unsafe { std::mem::zeroed() };
            s.blocks = v.blocks;
            s.droppedEvents = v.dropped_events;
            s.processErrors = v.process_errors;
            s.lastMicroseconds = v.last_microseconds;
            s.maximumMicroseconds = v.maximum_microseconds;
            s.deadlineMisses = v.deadline_misses;
            s.controlSilences = v.control_silences;
            s.idleBlocks = v.idle_blocks;
            s.restarts = v.restarts;
            s.cpuMicroseconds = v.cpu_microseconds;
            s
        }
        match self {
            Host::Direct(h) => of(h),
            Host::Pool(p) => {
                // SAFETY: as above.
                let mut r: oscairn_clap_statistics = unsafe { std::mem::zeroed() };
                for s in p.ctrl().desired.instances.iter().flatten() {
                    let v = of(&s.host);
                    r.blocks = r.blocks.max(v.blocks);
                    r.droppedEvents += v.droppedEvents;
                    r.processErrors += v.processErrors;
                    r.lastMicroseconds += v.lastMicroseconds;
                    r.maximumMicroseconds += v.maximumMicroseconds;
                    r.cpuMicroseconds += v.cpuMicroseconds;
                    r.deadlineMisses += v.deadlineMisses;
                    r.controlSilences += v.controlSilences;
                    r.idleBlocks += v.idleBlocks;
                    r.restarts += v.restarts;
                    r.lateBlocks += v.lateBlocks;
                    r.silentBlocks += v.silentBlocks;
                    r.allowanceMicroseconds = r.allowanceMicroseconds.max(v.allowanceMicroseconds);
                    r.busyBlocks += v.busyBlocks;
                    r.missPanics += v.missPanics;
                    r.minorFaults += v.minorFaults;
                    r.majorFaults += v.majorFaults;
                    r.involuntarySwitches += v.involuntarySwitches;
                }
                r.droppedEvents += p.drops.load(Relaxed);
                r.processErrors += p.errors.load(Relaxed);
                r
            }
            Host::Context(c) => if c.leads() { c.engine.host.worker_statistics() } else { no_statistics() },
        }
    }

    // ---- A plugin in a worker, on the audio thread (PluginHost's; a pool's as PreparedInstrument's) ----

    pub fn events_kept(&self) -> bool {
        matches!(self, Host::Direct(h) if h.events_kept())
    }
    pub fn handed(&self) -> bool {
        matches!(self, Host::Direct(h) if h.handed())
    }
    pub fn rest(&self, frames: u32) -> bool {
        matches!(self, Host::Direct(h) if h.rest(frames))
    }
    pub fn missed_blocks(&self) -> u64 {
        match self {
            Host::Direct(h) => h.missed_blocks(),
            Host::Pool(p) => p.playing_instances().map(|s| s.host.missed_blocks()).sum(),
            Host::Context(c) => if c.leads() { c.engine.host.missed_blocks() } else { 0 },
        }
    }
    /// Its worker stamps: the block's CPU time and its wait; a pool's CPU times summed and longest wait, unknown (-1)
    /// when any instance's is.
    pub fn block_times(&self) -> (f32, f32) {
        match self {
            Host::Direct(h) => h.block_times(),
            Host::Pool(p) => {
                let (mut cpu, mut wait, mut known) = (0f32, 0f32, false);
                for s in p.playing_instances() {
                    let (c, w) = s.host.block_times();
                    if c < 0.0 || w < 0.0 {
                        return (-1.0, -1.0);
                    }
                    cpu += c;
                    wait = wait.max(w);
                    known = true;
                }
                if known {
                    (cpu, wait)
                } else {
                    (-1.0, -1.0)
                }
            }
            Host::Context(c) => if c.leads() { c.engine.host.block_times() } else { (-1.0, -1.0) },
        }
    }
    /// # Safety
    /// As process; the buffers stay the block's until finish_process. False: it renders in process instead.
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
        // SAFETY: the caller's; the two Events share their layout.
        matches!(self, Host::Direct(h) if unsafe { h.start_process(inputs, ni, outputs, no, frames, events.cast(), count, transport) })
    }
    pub fn finish_process(&self) -> bool {
        matches!(self, Host::Direct(h) if h.finish_process())
    }
    /// # Safety
    /// As WorkerPlugin::start_grouped.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn start_grouped(
        &self,
        routes: &[crate::worker_host::GroupRoute],
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        // SAFETY: the caller's; the two Events share their layout.
        matches!(self, Host::Direct(h) if unsafe { h.start_grouped(routes, inputs, ni, outputs, no, frames, events.cast(), count, transport) })
    }

    pub fn failure(&self) -> String {
        match self {
            Host::Direct(h) => h.failure(),
            Host::Pool(p) => p.failure(),
            Host::Context(c) => c.engine.host.failure(),
        }
    }

    pub fn descriptor<R>(&self, f: impl FnOnce(&Descriptor) -> R) -> R {
        match self {
            Host::Direct(h) => h.descriptor(f),
            Host::Pool(p) => p.base().descriptor(f),
            Host::Context(c) => c.engine.host.descriptor(f),
        }
    }

    pub fn parameters<R>(&self, f: impl FnOnce(&[Parameter]) -> R) -> R {
        match self {
            Host::Direct(h) => h.parameters(f),
            Host::Pool(p) => p.base().parameters(f),
            Host::Context(c) => c.engine.host.parameters(f),
        }
    }

    pub fn ports<R>(&self, input: bool, f: impl FnOnce(&[Port]) -> R) -> R {
        match self {
            Host::Direct(h) => h.ports(input, f),
            Host::Pool(p) => p.base().ports(input, f),
            Host::Context(c) => {
                if input { f(&[]) } else { f(std::slice::from_ref(c.port())) }
            },
        }
    }

    /// PluginHost::mainAudioPorts: the ports of the plugin's main bus, or why there is none.
    pub fn main_ports(&self, input: bool) -> Result<Vec<u32>, String> {
        match self {
            Host::Direct(h) => h.main_ports(input),
            Host::Pool(p) => p.base().main_ports(input),
            Host::Context(c) if !input => Ok(vec![c.port().id]),
            Host::Context(_) => Err(crate::plugin::NO_MAIN_BUS.to_owned()),
        }
    }
    /// The LV2 host answering for the node's properties: a pool's selected instance (PreparedInstrument.cpp).
    #[cfg(feature = "lv2")]
    pub fn lv2(&self) -> Option<&crate::lv2::Lv2Plugin> {
        match self {
            Host::Direct(h) => h.lv2(),
            Host::Pool(p) => p.selected_host().lv2(),
            Host::Context(_) => None,
        }
    }

    pub fn note_input_ports(&self) -> u32 {
        match self {
            Host::Direct(h) => h.note_input_ports(),
            Host::Pool(p) => p.note_ports,
            Host::Context(c) => c.engine.host.note_input_ports(),
        }
    }

    pub fn note_output_ports(&self) -> u32 {
        match self {
            Host::Direct(h) => h.note_output_ports(),
            Host::Pool(_) => 0,
            Host::Context(_) => 0,
        }
    }

    pub fn uses_clap_notes(&self, port: u32) -> bool {
        match self {
            Host::Direct(h) => h.uses_clap_notes(port),
            Host::Pool(p) => port < p.note_ports,
            Host::Context(c) => c.engine.host.uses_clap_notes(port),
        }
    }

    pub fn takes_sysex(&self) -> bool {
        match self {
            Host::Direct(h) => h.takes_sysex(),
            Host::Pool(p) => p.base().takes_sysex(),
            Host::Context(c) => c.engine.host.takes_sysex(),
        }
    }

    pub fn emits_sysex(&self) -> bool {
        match self {
            Host::Direct(h) => h.emits_sysex(),
            Host::Pool(_) => false,
            Host::Context(_) => false,
        }
    }

    pub fn supports_state(&self) -> bool {
        match self {
            Host::Direct(h) => h.supports_state(),
            Host::Pool(p) => p.selected_host().supports_state(),
            Host::Context(c) => c.engine.host.supports_state(),
        }
    }

    pub fn sound_context_mode(&self) -> &'static str {
        match self {
            Host::Direct(h) => {
                if h.sound_context_capacity() != 0 {
                    "native"
                } else {
                    "unsupported"
                }
            }
            Host::Pool(_) => "instances",
            Host::Context(c) => c.engine.host.sound_context_mode(),
        }
    }

    pub fn sound_context_capacity(&self) -> u32 {
        match self {
            Host::Direct(h) => h.sound_context_capacity(),
            Host::Pool(_) => CAPACITY as u32,
            Host::Context(c) => c.engine.host.sound_context_capacity(),
        }
    }

    pub fn has_window(&self) -> bool {
        match self {
            Host::Direct(h) => h.has_window(),
            Host::Pool(p) => p.selected_host().has_window(),
            Host::Context(c) => c.engine.host.has_window(),
        }
    }

    pub fn prepares_snapshots(&self) -> bool {
        match self {
            Host::Direct(h) => h.prepares_snapshots(),
            Host::Pool(_) => false,
            Host::Context(c) => c.engine.host.prepares_snapshots(),
        }
    }

    pub fn rings_out(&self) -> bool {
        match self {
            Host::Direct(h) => h.rings_out(),
            Host::Pool(_) => false,
            Host::Context(c) => c.engine.host.rings_out(),
        }
    }

    pub fn context_bus_count(&self) -> u32 {
        match self {
            Host::Direct(h) => h.context_bus_count(),
            Host::Pool(_) => 0,
            Host::Context(c) => c.engine.host.context_bus_count(),
        }
    }

    pub fn saves_sounds(&self) -> bool {
        match self {
            Host::Direct(h) => h.saves_sounds(),
            Host::Pool(_) => false,
            Host::Context(c) => c.engine.host.saves_sounds(),
        }
    }

    pub fn revision(&self) -> u64 {
        match self {
            Host::Direct(h) => h.revision(),
            Host::Pool(p) => p.base().revision(),
            Host::Context(c) => c.engine.host.revision(),
        }
    }

    pub fn value_rescans(&self) -> u64 {
        match self {
            Host::Direct(h) => h.value_rescans(),
            Host::Pool(p) => p.selected_host().value_rescans(),
            Host::Context(c) => c.value_revision(),
        }
    }

    pub fn service(&self) {
        match self {
            Host::Direct(h) => h.service(),
            Host::Pool(p) => p.service(),
            Host::Context(c) => c.service(),
        }
    }

    pub fn reset(&self) -> bool {
        match self {
            Host::Direct(h) => h.reset(),
            Host::Pool(p) => p.reset(),
            Host::Context(c) => c.engine.host.reset(),
        }
    }

    pub fn reconfigure(&self, rate: f64, frames: u32) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.reconfigure(rate, frames),
            Host::Pool(p) => p.reconfigure(rate, frames),
            Host::Context(c) => c.engine.host.reconfigure(rate, frames),
        }
    }

    pub fn set_offline(&self, offline: bool) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.set_offline(offline),
            Host::Pool(p) => p.ctrl().desired.instances.iter().flatten().try_for_each(|s| s.host.set_offline(offline)),
            Host::Context(c) => c.engine.host.set_offline(offline),
        }
    }

    pub fn set_memory_room(&self, bytes: u64) {
        match self {
            Host::Direct(h) => h.set_memory_room(bytes),
            Host::Pool(p) => p.set_memory_room(bytes),
            Host::Context(c) => c.engine.host.set_memory_room(bytes),
        }
    }

    pub fn set_active_outputs(&self, ports: u64) {
        match self {
            Host::Direct(h) => h.set_active_outputs(ports),
            Host::Pool(p) => p.set_active_outputs(ports),
            Host::Context(c) => c.engine.host.set_active_outputs(ports),
        }
    }

    pub fn set_assets(&self, assets: Option<oscairn_clap_assets>) {
        match self {
            Host::Direct(h) => h.set_assets(assets),
            Host::Pool(p) => p.set_assets(assets),
            Host::Context(c) => c.engine.host.set_assets(assets),
        }
    }

    pub fn show_window(&self, show: bool, title: &str) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.show_window(show, title),
            Host::Pool(p) => p.show_window(show, title),
            Host::Context(c) => c.engine.host.show_window(show, title),
        }
    }

    pub fn declared_memory(&self) -> Option<oscairn_memory_t> {
        match self {
            Host::Direct(h) => h.declared_memory(),
            Host::Pool(p) => p.declared_memory(),
            Host::Context(c) => c.engine.host.declared_memory(),
        }
    }

    pub fn effect_context(&self) -> Result<Plugin, Failure> {
        match self {
            Host::Direct(h) => h.effect_context(),
            Host::Pool(_) | Host::Context(_) => Err(Failure::runtime("Plugin has no native effect contexts")), // sound_context.h has none
        }
    }

    pub fn presets(&self) -> Result<Vec<(String, String)>, Failure> {
        match self {
            Host::Direct(h) => h.presets(),
            Host::Pool(p) => p.base().presets(),
            Host::Context(c) => c.engine.host.presets(),
        }
    }

    pub fn effect_resources(&self) -> Option<oscairn_effect_resources_t> {
        match self {
            Host::Direct(h) => h.effect_resources(),
            Host::Pool(_) | Host::Context(_) => None,
        }
    }

    pub fn parameter_value(&self, id: u32) -> f64 {
        match self {
            Host::Direct(h) => h.parameter_value(id),
            Host::Pool(p) => p.selected_host().parameter_value(id),
            Host::Context(c) => c.parameter_value(id),
        }
    }

    pub fn parameter_text(&self, id: u32, value: f64) -> Vec<u8> {
        match self {
            Host::Direct(h) => h.parameter_text(id, value),
            Host::Pool(p) => p.selected_host().parameter_text(id, value),
            Host::Context(c) => c.engine.host.parameter_text(id, value),
        }
    }

    pub fn set_parameter(&self, id: u32, value: f64) -> bool {
        match self {
            Host::Direct(h) => h.set_parameter(id, value),
            Host::Pool(p) => p.selected_call(|h| h.set_parameter(id, value)),
            Host::Context(c) => c.set_parameter(id, value),
        }
    }

    pub fn parameter_gesture(&self, id: u32, begin: bool) -> bool {
        match self {
            Host::Direct(h) => h.parameter_gesture(id, begin),
            Host::Pool(p) => p.selected_call(|h| h.parameter_gesture(id, begin)),
            Host::Context(c) => c.parameter_gesture(id, begin),
        }
    }

    /// PluginHost::sendEvent: an event straight to the plugin at its next block, past the graph's note routing (the
    /// transport's stop to a note effect). Control thread. False: not taken, or a pool or sound context, which cannot.
    pub fn send_event(&self, e: &Event) -> bool {
        matches!(self, Host::Direct(h) if h.send_event(&oscairn_clap_host::event::Event { bytes: e.0 }))
    }

    pub fn pop_output(&self) -> Option<oscairn_clap_host::event::Event> {
        match self {
            Host::Direct(h) => h.pop_output(),
            Host::Pool(p) => p.pop_output(),
            Host::Context(_) => None,
        }
    }

    pub fn save_state(&self, path: &str) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.save_state(path),
            Host::Pool(p) => p.selected_host().save_state(path),
            Host::Context(c) => c.engine.host.save_state(path),
        }
    }

    /// The host's item pickers (RFC 0052): the sound that plays now is the one a picker shows and changes.
    pub fn has_item_choice(&self) -> bool {
        match self {
            Host::Direct(h) => h.has_item_choice(),
            Host::Pool(p) => p.selected_host().has_item_choice(),
            Host::Context(c) => c.engine.host.has_item_choice(),
        }
    }
    pub fn set_item(&self, picker: &str, type_: &str, item: Option<&oscairn_clap_sys::oscairn_item_t>) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.set_item(picker, type_, item),
            Host::Pool(p) => p.selected_host().set_item(picker, type_, item),
            Host::Context(c) => c.engine.host.set_item(picker, type_, item),
        }
    }
    pub fn get_item(&self, picker: &str) -> Result<Option<(String, String)>, Failure> {
        match self {
            Host::Direct(h) => h.get_item(picker),
            Host::Pool(p) => p.selected_host().get_item(picker),
            Host::Context(c) => c.engine.host.get_item(picker),
        }
    }
    /// A feed for the layout's widgets (RFC 0051), of the sound that plays now as the pickers are.
    pub fn widget_feed(&self, name: &str, known: Option<u32>) -> Option<oscairn_clap_host::FeedValues> {
        match self {
            Host::Direct(h) => h.widget_feed(name, known),
            Host::Pool(p) => p.selected_host().widget_feed(name, known),
            Host::Context(c) => c.engine.host.widget_feed(name, known),
        }
    }
    /// oscairn.ui-channel (RFC 0048), of the sound that plays now, as widget_feed.
    pub fn ui_channels(&self) -> Vec<oscairn_clap_host::ui_channel::ChannelStatus> {
        match self {
            Host::Direct(h) => h.ui_channels(),
            Host::Pool(p) => p.selected_host().ui_channels(),
            Host::Context(c) => c.engine.host.ui_channels(),
        }
    }
    pub fn ui_read(&self, name: &str) -> Option<oscairn_clap_host::ui_channel::Messages> {
        match self {
            Host::Direct(h) => h.ui_read(name),
            Host::Pool(p) => p.selected_host().ui_read(name),
            Host::Context(c) => c.engine.host.ui_read(name),
        }
    }
    pub fn ui_send(&self, name: &str, data: &[u8]) -> Result<(), String> {
        match self {
            Host::Direct(h) => h.ui_send(name, data),
            Host::Pool(p) => p.selected_host().ui_send(name, data),
            Host::Context(c) => c.engine.host.ui_send(name, data),
        }
    }

    pub fn load_state(&self, path: &str) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.load_state(path),
            Host::Pool(p) => {
                let id = p.prepare_sound("Restored", &[], path, "", "", "", "")?;
                let _ = p.select_sound(id, -1)?;
                Ok(())
            }
            Host::Context(c) => c.engine.host.load_state(path),
        }
    }

    pub fn load_preset(&self, uri: &str) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.load_preset(uri),
            Host::Pool(p) => {
                let id = p.prepare_sound("Preset", &[], "", uri, "", "", "")?;
                let _ = p.select_sound(id, -1)?;
                Ok(())
            }
            Host::Context(c) => c.engine.host.load_preset(uri),
        }
    }

    pub fn asset_dependencies(&self) -> Result<Vec<(String, String, String, bool)>, Failure> {
        match self {
            Host::Direct(h) => h.asset_dependencies(),
            Host::Pool(p) => p.asset_dependencies(),
            Host::Context(c) => c.engine.host.asset_dependencies(),
        }
    }

    pub fn sound_contexts(&self) -> Vec<oscairn_sound_context_info_t> {
        match self {
            Host::Direct(h) => h.sound_contexts(),
            Host::Pool(p) => p.sound_contexts(),
            Host::Context(c) => c.sound_contexts(),
        }
    }
    /// The checked form used by SoundContext::service; a worker failure is not an empty context list.
    pub fn try_sound_contexts(&self) -> Result<Vec<oscairn_sound_context_info_t>, Failure> {
        match self {
            Host::Direct(h) => h.try_sound_contexts(),
            Host::Pool(p) => Ok(p.sound_contexts()),
            Host::Context(c) => c.engine.host.try_sound_contexts(),
        }
    }

    pub fn sound_values(&self, id: u32) -> Vec<oscairn_sound_parameter_t> {
        match self {
            Host::Direct(h) => h.sound_values(id),
            Host::Pool(p) => p.base().sound_values(id),
            Host::Context(c) => c.sound_values(id),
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
        match self {
            Host::Direct(h) => h.prepare_sound(name, values, state, preset, sfz, library, directory),
            Host::Pool(p) => p.prepare_sound(name, values, state, preset, sfz, library, directory),
            Host::Context(c) => c.prepare_sound(name, values, state, preset, sfz, library, directory),
        }
    }

    pub fn select_sound(&self, id: u32, channel: i16) -> Result<bool, Failure> {
        match self {
            Host::Direct(h) => h.select_sound(id, channel),
            Host::Pool(p) => p.select_sound(id, channel),
            Host::Context(c) => c.select_sound(id, channel),
        }
    }

    pub fn discard_sound(&self, id: u32, cut_tail: bool) -> Result<bool, Failure> {
        match self {
            Host::Direct(h) => h.discard_sound(id, cut_tail),
            Host::Pool(p) => p.discard_sound(id, cut_tail),
            Host::Context(c) => c.discard_sound(id, cut_tail),
        }
    }

    pub fn choke_retiring(&self) -> bool {
        match self {
            Host::Direct(h) => h.choke_retiring(),
            Host::Pool(_) => false,
            Host::Context(c) => c.engine.host.choke_retiring(),
        }
    }

    pub fn prepare_snapshot(&self, directory: &str) -> Result<[u32; 16], Failure> {
        match self {
            Host::Direct(h) => h.prepare_snapshot(directory),
            Host::Pool(_) => Err(Failure::invalid("Plugin cannot prepare a snapshot beside its sounds")),
            Host::Context(c) => c.engine.host.prepare_snapshot(directory),
        }
    }

    pub fn save_snapshot(&self, directory: &str) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.save_snapshot(directory),
            Host::Pool(p) => p.save_snapshot(directory),
            Host::Context(c) => c.save_snapshot(directory),
        }
    }

    pub fn load_snapshot(&self, directory: &str) -> Result<(), Failure> {
        match self {
            Host::Direct(h) => h.load_snapshot(directory),
            Host::Pool(p) => p.load_snapshot(directory),
            Host::Context(c) => c.load_snapshot(directory),
        }
    }

    // --- Audio thread methods (zero allocation, zero locks) ---

    pub fn panic(&self) {
        match self {
            Host::Direct(h) => h.panic(),
            Host::Pool(p) => p.panic.store(true, Relaxed),
            Host::Context(c) => c.engine.host.panic(),
        }
    }

    pub fn output_events(&self) -> &[Event] {
        match self {
            Host::Direct(h) => {
                let ev = h.output_events();
                // SAFETY: oscairn_clap_host::event::Event and crate::event::Event are both #[repr(C, align(8))] [u8; 64].
                unsafe { std::slice::from_raw_parts(ev.as_ptr().cast::<Event>(), ev.len()) }
            }
            Host::Pool(p) => p.output_events(),
            Host::Context(_) => &[],
        }
    }

    pub fn output_event_drops(&self) -> u64 {
        match self {
            Host::Direct(h) => h.output_event_drops(),
            Host::Pool(p) => p.output_event_drops(),
            Host::Context(_) => 0,
        }
    }

    pub fn statistics(&self) -> Statistics {
        match self {
            Host::Direct(h) => h.statistics(),
            Host::Pool(p) => p.statistics(),
            Host::Context(c) => if c.leads() { c.engine.host.statistics() } else { Statistics::default() },
        }
    }

    pub fn asleep(&self) -> bool {
        match self {
            Host::Direct(h) => h.asleep(),
            Host::Pool(p) => p.asleep(),
            Host::Context(c) => c.engine.host.asleep(),
        }
    }

    pub fn was_reset(&self) -> bool {
        match self {
            Host::Direct(h) => h.was_reset(),
            Host::Pool(p) => p.was_reset(),
            Host::Context(c) => c.engine.host.was_reset(),
        }
    }

    pub fn voice_budget(&self) -> bool {
        match self {
            Host::Direct(h) => h.voice_budget(),
            Host::Pool(p) => p.playing().voice_budget(),
            Host::Context(c) => c.engine.host.voice_budget(),
        }
    }

    pub fn honors_volume(&self) -> bool {
        match self {
            Host::Direct(h) => h.honors_volume(),
            Host::Pool(p) => p.playing().honors_volume(),
            Host::Context(c) => c.engine.host.honors_volume(),
        }
    }

    pub fn set_voice_limits(&self, limit: u32, contexts: &[oscairn_voice_budget_context_t]) {
        match self {
            Host::Direct(h) => h.set_voice_limits(limit, contexts),
            Host::Pool(p) => p.playing().set_voice_limits(limit, contexts),
            Host::Context(c) => c.engine.host.set_voice_limits(limit, contexts),
        }
    }

    pub fn voice_report(&self) -> (u32, f64, *const oscairn_voice_budget_note_t, u32) {
        match self {
            Host::Direct(h) => h.voice_report(),
            Host::Pool(p) => p.playing().voice_report(),
            Host::Context(c) => c.engine.host.voice_report(),
        }
    }

    pub fn importance_report(&self) -> (*const oscairn_voice_budget_importance_t, u32) {
        match self {
            Host::Direct(h) => h.importance_report(),
            Host::Pool(p) => p.playing().importance_report(),
            Host::Context(c) => c.engine.host.importance_report(),
        }
    }

    pub fn block_microseconds(&self) -> f64 {
        match self {
            Host::Direct(h) => h.block_microseconds(),
            Host::Pool(p) => p.block_microseconds(),
            Host::Context(c) => if c.leads() { c.engine.host.statistics().last_microseconds } else { 0.0 },
        }
    }

    /// # Safety
    /// Called on the audio thread only; `inputs`, `outputs`, `events`, and `transport` obey `Instance::process`.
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
        match self {
            Host::Direct(h) => {
                // SAFETY: caller's contract; crate::event::Event and oscairn_clap_host::event::Event share layout.
                unsafe { h.process(inputs, ni, outputs, no, frames, events.cast(), count, transport) }
            }
            Host::Pool(p) => {
                // SAFETY: caller's contract.
                unsafe { p.process(outputs, no, frames, events, count, transport) }
            }
            Host::Context(_) => false,
        }
    }
}

/// Audio-thread-only state for one slot instance.
struct SlotAudio {
    notes: NoteRoute,
    _audio: Box<[f32]>,
    outputs: Box<[*mut f32]>,
    events: Box<[Event]>,
    count: u32,
    running: bool,
}

/// One pooled plugin instance and its per-instance audio/control bookkeeping.
struct SlotInstance {
    host: Arc<Plugin>,
    id: u32,
    name: String,
    last_selection: AtomicU64,
    selected: AtomicU32,
    owned: AtomicU32,
    rendered: AtomicBool,
    audio: UnsafeCell<SlotAudio>,
}

// SAFETY: `SlotAudio` is only accessed on the audio thread; `host` is Send+Sync; remaining fields are immutable or atomic.
unsafe impl Send for SlotInstance {}
// SAFETY: as Send.
unsafe impl Sync for SlotInstance {}

impl SlotInstance {
    fn new(host: Arc<Plugin>, id: u32, name: String, frames: u32) -> SlotInstance {
        let channels: usize = host.ports(false, |ps| ps.iter().map(|p| p.channels as usize).sum());
        let mut audio = vec![0.0f32; channels * frames as usize].into_boxed_slice();
        let base = audio.as_mut_ptr();
        let outputs: Box<[*mut f32]> = (0..channels).map(|c| base.wrapping_add(c * frames as usize)).collect();
        let clap = (0..16).fold(0u16, |m, p| m | u16::from(host.uses_clap_notes(p)) << p);
        let notes = NoteRoute::new(host.note_input_ports(), clap, 0);
        let events = vec![Event::default(); EVENT_CAPACITY].into_boxed_slice();
        SlotInstance {
            host,
            id,
            name,
            last_selection: AtomicU64::new(0),
            selected: AtomicU32::new(0),
            owned: AtomicU32::new(0),
            rendered: AtomicBool::new(false),
            audio: UnsafeCell::new(SlotAudio { notes, _audio: audio, outputs, events, count: 0, running: false }),
        }
    }

    /// # Safety
    /// Audio thread only.
    #[allow(clippy::mut_from_ref)]
    unsafe fn audio_mut(&self) -> &mut SlotAudio {
        // SAFETY: audio-thread exclusive access (PreparedInstrument's contract).
        unsafe { &mut *self.audio.get() }
    }
}

#[derive(Clone)]
struct Plan {
    instances: [Option<Arc<SlotInstance>>; CAPACITY],
    selected: [u8; 16],
    revision: u64,
}

impl Plan {
    fn empty() -> Plan {
        Plan { instances: std::array::from_fn(|_| None), selected: [0; 16], revision: 0 }
    }
}

struct ControlState {
    desired: Plan,
    next_context: u32,
    rate: f64,
    room: u64,
    assets: Option<oscairn_clap_assets>,
    active_outputs: Option<u64>,
}

struct AudioState {
    current: *mut Plan,
    output: Box<[Event]>,
    output_count: u32,
    next_note: u32,
    pedal: [[u8; 16]; 16],
    asleep: bool,
    reset: bool,
}

/// PreparedInstrument (core/engine/src/PreparedInstrument.cpp).
pub struct PreparedInstrument {
    control: UnsafeCell<ControlState>,
    audio: UnsafeCell<AudioState>,
    pending: AtomicPtr<Plan>,
    retired: [AtomicPtr<Plan>; RETIRED_CAPACITY],
    retired_head: AtomicUsize,
    retired_tail: AtomicUsize,
    applied: AtomicU64,
    panic: AtomicBool,
    drops: AtomicU64,
    errors: AtomicU64,
    frames: u32,
    note_ports: u32,
    late: bool, // its first instance's one_block_late, fixed for that host's life as for this node's
}

// SAFETY: control methods run exclusively on the control thread; audio methods run exclusively on the audio thread;
// shared state crosses threads only through atomics and Box<Plan> handoff.
unsafe impl Send for PreparedInstrument {}
// SAFETY: as Send.
unsafe impl Sync for PreparedInstrument {}

impl Drop for PreparedInstrument {
    fn drop(&mut self) {
        let pending = self.pending.swap(null_mut(), AcqRel);
        if !pending.is_null() {
            // SAFETY: Box::into_raw allocated this plan and nothing else frees it.
            drop(unsafe { Box::from_raw(pending) });
        }
        let current = self.audio.get_mut().current;
        if !current.is_null() {
            // SAFETY: as pending.
            drop(unsafe { Box::from_raw(current) });
        }
        self.collect();
    }
}

impl PreparedInstrument {
    pub fn new(h: Plugin, rate: f64, frames: u32) -> PreparedInstrument {
        let note_ports = h.note_input_ports();
        let late = h.one_block_late();
        let slot0 = Arc::new(SlotInstance::new(Arc::new(h), 0, "Default".to_owned(), frames));
        slot0.selected.store(0xffff, Relaxed);
        let mut desired = Plan::empty();
        desired.instances[0] = Some(slot0);
        let current = Box::into_raw(Box::new(desired.clone()));
        PreparedInstrument {
            control: UnsafeCell::new(ControlState { desired, next_context: 1, rate, room: 0, assets: None, active_outputs: None }),
            audio: UnsafeCell::new(AudioState {
                current,
                output: vec![Event::default(); EVENT_CAPACITY].into_boxed_slice(),
                output_count: 0,
                next_note: 0,
                pedal: [[0; 16]; 16],
                asleep: false,
                reset: false,
            }),
            pending: AtomicPtr::new(null_mut()),
            retired: std::array::from_fn(|_| AtomicPtr::new(null_mut())),
            retired_head: AtomicUsize::new(0),
            retired_tail: AtomicUsize::new(0),
            applied: AtomicU64::new(0),
            panic: AtomicBool::new(false),
            drops: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            frames,
            note_ports,
            late,
        }
    }

    /// The instances the audio thread plays now (current_'s). Audio thread.
    fn playing_instances(&self) -> impl Iterator<Item = &SlotInstance> {
        // SAFETY: audio thread owns `current`, which is non-null.
        let plan = unsafe { &*self.audio_ref().current };
        plan.instances.iter().flatten().map(|s| &**s)
    }

    fn ctrl(&self) -> &ControlState {
        // SAFETY: control-thread only.
        unsafe { &*self.control.get() }
    }

    #[allow(clippy::mut_from_ref)]
    fn ctrl_mut(&self) -> &mut ControlState {
        // SAFETY: control-thread exclusive access (single control thread).
        unsafe { &mut *self.control.get() }
    }

    fn audio_ref(&self) -> &AudioState {
        // SAFETY: audio-thread only.
        unsafe { &*self.audio.get() }
    }

    #[allow(clippy::mut_from_ref)]
    fn audio_mut(&self) -> &mut AudioState {
        // SAFETY: audio-thread exclusive access (single audio thread).
        unsafe { &mut *self.audio.get() }
    }

    fn base(&self) -> &Plugin {
        let c = self.ctrl();
        // Slot 0 is always present by invariant.
        &c.desired.instances[0].as_ref().expect("default pool slot").host
    }

    fn selected_host(&self) -> &Plugin {
        let c = self.ctrl();
        let idx = usize::from(c.desired.selected[0]);
        &c.desired.instances[idx].as_ref().or(c.desired.instances[0].as_ref()).expect("selected pool slot").host
    }

    fn playing(&self) -> &Plugin {
        let a = self.audio_ref();
        // SAFETY: audio thread owns `current`, which is non-null.
        let plan = unsafe { &*a.current };
        let idx = usize::from(plan.selected[0]);
        &plan.instances[idx].as_ref().or(plan.instances[0].as_ref()).expect("playing pool slot").host
    }

    fn collect(&self) {
        loop {
            let tail = self.retired_tail.load(Relaxed);
            if tail == self.retired_head.load(Acquire) {
                break;
            }
            let p = self.retired[tail % RETIRED_CAPACITY].swap(null_mut(), Relaxed);
            self.retired_tail.store(tail + 1, Release);
            if !p.is_null() {
                // SAFETY: Box::into_raw allocated this plan and audio thread retired it once.
                drop(unsafe { Box::from_raw(p) });
            }
        }
    }

    fn publish(&self, mut next: Plan) {
        let c = self.ctrl_mut();
        next.revision = c.desired.revision + 1;
        c.desired = next.clone();
        let old = self.pending.swap(Box::into_raw(Box::new(next)), AcqRel);
        if !old.is_null() {
            // SAFETY: plan never adopted by the audio thread.
            drop(unsafe { Box::from_raw(old) });
        }
        self.collect();
    }

    fn index_of(&self, id: u32) -> Option<usize> {
        self.ctrl().desired.instances.iter().position(|s| s.as_ref().is_some_and(|s| s.id == id))
    }

    fn selected_call(&self, mut call: impl FnMut(&Plugin) -> bool) -> bool {
        let c = self.ctrl();
        let mut seen = [false; CAPACITY];
        let mut ok = true;
        for &i in &c.desired.selected {
            let idx = usize::from(i);
            if idx < CAPACITY && !seen[idx] {
                seen[idx] = true;
                if let Some(s) = &c.desired.instances[idx] {
                    ok = call(&s.host) && ok;
                }
            }
        }
        ok
    }

    fn check_layout(base: &Plugin, h: &Plugin) -> Result<(), Failure> {
        // A reused slot is the same host: comparing it with itself would lock a worker's parameter mutex twice.
        if std::ptr::eq(base, h) {
            return Ok(());
        }
        let same_ports = |input: bool| {
            base.ports(input, |a| {
                h.ports(input, |b| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.id == y.id && x.channels == y.channels && x.flags == y.flags))
            })
        };
        if !same_ports(true) || !same_ports(false) || base.note_input_ports() != h.note_input_ports() || base.note_output_ports() != h.note_output_ports() {
            return Err(Failure::runtime("Prepared sound changed the plugin port layout"));
        }
        for p in 0..h.note_input_ports() {
            if base.uses_clap_notes(p) != h.uses_clap_notes(p) {
                return Err(Failure::runtime("Prepared sound changed note dialects"));
            }
        }
        let same_params = base.parameters(|a| {
            h.parameters(|b| {
                a.len() == b.len()
                    && a.iter().zip(b).all(|(x, y)| x.id == y.id && x.minimum == y.minimum && x.maximum == y.maximum && x.flags == y.flags)
            })
        });
        if !same_params {
            return Err(Failure::runtime("Prepared sound changed parameter metadata"));
        }
        Ok(())
    }

    pub fn service(&self) {
        self.collect();
        for s in self.ctrl().desired.instances.iter().flatten() {
            s.host.service();
        }
    }

    pub fn failure(&self) -> String {
        for s in self.ctrl().desired.instances.iter().flatten() {
            let f = s.host.failure();
            if !f.is_empty() {
                return f.to_owned();
            }
        }
        String::new()
    }

    pub fn reset(&self) -> bool {
        let mut ok = true;
        for s in self.ctrl().desired.instances.iter().flatten() {
            ok = s.host.reset() && ok;
        }
        ok
    }

    pub fn reconfigure(&self, rate: f64, frames: u32) -> Result<(), Failure> {
        if frames != self.frames {
            return Err(Failure::invalid("A prepared instrument keeps its block size"));
        }
        for s in self.ctrl().desired.instances.iter().flatten() {
            s.host.reconfigure(rate, frames)?;
        }
        self.ctrl_mut().rate = rate;
        Ok(())
    }

    pub fn set_memory_room(&self, bytes: u64) {
        self.ctrl_mut().room = bytes;
    }

    pub fn set_active_outputs(&self, ports: u64) {
        let c = self.ctrl_mut();
        c.active_outputs = Some(ports);
        for s in c.desired.instances.iter().flatten() {
            s.host.set_active_outputs(ports);
        }
    }

    pub fn set_assets(&self, assets: Option<oscairn_clap_assets>) {
        let c = self.ctrl_mut();
        c.assets = assets;
        for s in c.desired.instances.iter().flatten() {
            s.host.set_assets(assets);
        }
    }

    pub fn show_window(&self, show: bool, title: &str) -> Result<(), Failure> {
        if show {
            return self.selected_host().show_window(true, title);
        }
        for s in self.ctrl().desired.instances.iter().flatten() {
            let _ = s.host.show_window(false, "");
        }
        Ok(())
    }

    pub fn declared_memory(&self) -> Option<oscairn_memory_t> {
        let mut sum: Option<oscairn_memory_t> = None;
        for s in self.ctrl().desired.instances.iter().flatten() {
            if let Some(m) = s.host.declared_memory() {
                let acc = sum.get_or_insert(oscairn_memory_t { shared_bytes: 0, context_bytes: 0, asset_bytes: 0 });
                acc.shared_bytes += m.shared_bytes;
                acc.context_bytes += m.context_bytes;
                acc.asset_bytes += m.asset_bytes;
            }
        }
        sum
    }

    pub fn asset_dependencies(&self) -> Result<Vec<(String, String, String, bool)>, Failure> {
        let mut out: Vec<(String, String, String, bool)> = Vec::new();
        for s in self.ctrl().desired.instances.iter().flatten() {
            for r in s.host.asset_dependencies()? {
                if !out.iter().any(|o| o.0 == r.0 && o.1 == r.1 && o.2 == r.2) {
                    out.push(r);
                }
            }
        }
        Ok(out)
    }

    pub fn pop_output(&self) -> Option<oscairn_clap_host::event::Event> {
        let selected_ptr = std::ptr::from_ref(self.selected_host());
        let mut found = None;
        for s in self.ctrl().desired.instances.iter().flatten() {
            if std::ptr::eq(std::ptr::from_ref(&*s.host), selected_ptr) {
                if found.is_none() {
                    found = s.host.pop_output();
                }
            } else {
                while s.host.pop_output().is_some() {}
            }
        }
        found
    }

    pub fn output_event_drops(&self) -> u64 {
        let mut n = self.drops.load(Relaxed);
        for s in self.ctrl().desired.instances.iter().flatten() {
            n += s.host.output_event_drops();
        }
        n
    }

    pub fn statistics(&self) -> Statistics {
        let mut r = Statistics::default();
        for s in self.ctrl().desired.instances.iter().flatten() {
            let v = s.host.statistics();
            r.blocks = r.blocks.max(v.blocks);
            r.dropped_events += v.dropped_events;
            r.process_errors += v.process_errors;
            r.last_microseconds += v.last_microseconds;
            r.maximum_microseconds += v.maximum_microseconds;
            r.deadline_misses += v.deadline_misses;
            r.control_silences += v.control_silences;
            r.idle_blocks += v.idle_blocks;
            r.restarts += v.restarts;
            r.cpu_microseconds += v.cpu_microseconds;
        }
        r.dropped_events += self.drops.load(Relaxed);
        r.process_errors += self.errors.load(Relaxed);
        r
    }

    pub fn sound_contexts(&self) -> Vec<oscairn_sound_context_info_t> {
        let applied = self.applied.load(Acquire);
        let mut result = Vec::new();
        for s in self.ctrl().desired.instances.iter().flatten() {
            let mut name = [0 as std::ffi::c_char; 64];
            for (dst, &src) in name.iter_mut().zip(s.name.as_bytes()).take(63) {
                *dst = src as std::ffi::c_char;
            }
            let selected_channels = s.selected.load(Relaxed);
            let active_voices = s.owned.load(Relaxed);
            let idle = selected_channels == 0 && active_voices == 0 && !s.rendered.load(Relaxed) && applied >= s.last_selection.load(Relaxed);
            result.push(oscairn_sound_context_info_t { id: s.id, name, selected_channels, active_voices, idle });
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_sound(
        &self,
        name: &str,
        patch: &[oscairn_sound_parameter_t],
        state_path: &str,
        preset: &str,
        sfz: &str,
        library: &str,
        directory: &str,
    ) -> Result<u32, Failure> {
        if !sfz.is_empty() || !library.is_empty() || !directory.is_empty() {
            return Err(Failure::invalid("Hosted instruments do not accept SFZ patches"));
        }
        if name.is_empty() || name.len() > 63 || name.as_bytes().contains(&0) || patch.len() > 128 || (!state_path.is_empty() && !preset.is_empty()) {
            return Err(Failure::invalid("Invalid prepared sound name, patch, or state/preset combination"));
        }
        let (slot, next_context, rate, room, assets, active_outputs, path, plugin_id) = {
            let c = self.ctrl();
            let Some(slot) = c.desired.instances.iter().position(Option::is_none) else {
                return Err(Failure::runtime("Prepared instrument capacity exhausted"));
            };
            if c.next_context == CLAP_INVALID_ID {
                return Err(Failure::runtime("Prepared instrument capacity exhausted"));
            }
            let base = self.base();
            base.parameters(|parameters| -> Result<(), Failure> {
                for (i, v) in patch.iter().enumerate() {
                    let Some(p) = parameters.iter().find(|p| p.id == v.id) else {
                        return Err(Failure::invalid("Invalid prepared sound parameter"));
                    };
                    if (p.flags & CLAP_PARAM_IS_READONLY) != 0
                        || !v.value.is_finite()
                        || v.value < p.minimum
                        || v.value > p.maximum
                        || patch[..i].iter().any(|x| x.id == v.id)
                    {
                        return Err(Failure::invalid("Invalid prepared sound parameter"));
                    }
                }
                Ok(())
            })?;
            let (path, plugin_id) = base.descriptor(|d| (d.path.to_string_lossy().into_owned(), d.id.to_string_lossy().into_owned()));
            (slot, c.next_context, c.rate, c.room, c.assets, c.active_outputs, path, plugin_id)
        };
        let h = Plugin::load(&path, &plugin_id, rate, self.frames, self.base().offline(), room, assets)?;
        h.set_assets(assets);
        if let Some(mask) = active_outputs {
            h.set_active_outputs(mask);
        }
        if !state_path.is_empty() {
            h.set_memory_room(room);
            let res = h.load_state(state_path);
            h.set_memory_room(0);
            res?;
        }
        if !preset.is_empty() {
            h.load_preset(preset)?;
        }
        Self::check_layout(self.base(), &h)?;
        for p in patch {
            if !h.set_parameter(p.id, p.value) {
                return Err(Failure::runtime("Prepared parameter queue full"));
            }
        }
        h.service();
        let mut next = self.ctrl().desired.clone();
        next.instances[slot] = Some(Arc::new(SlotInstance::new(Arc::new(h), next_context, name.to_owned(), self.frames)));
        self.publish(next);
        self.ctrl_mut().next_context = next_context + 1;
        Ok(next_context)
    }

    pub fn select_sound(&self, id: u32, channel: i16) -> Result<bool, Failure> {
        if !(-1..=15).contains(&channel) {
            return Err(Failure::invalid("Invalid sound channel"));
        }
        let Some(i) = self.index_of(id) else {
            return Ok(false);
        };
        let mut next = self.ctrl().desired.clone();
        if channel < 0 {
            next.selected.fill(i as u8);
        } else {
            next.selected[channel as usize] = i as u8;
        }
        if let Some(inst) = &next.instances[i] {
            inst.last_selection.store(next.revision + 1, Relaxed);
        }
        self.publish(next);
        Ok(true)
    }

    pub fn discard_sound(&self, id: u32, cut_tail: bool) -> Result<bool, Failure> {
        let Some(i) = self.index_of(id) else {
            return Ok(false);
        };
        if i == 0 {
            return Ok(false);
        }
        let c = self.ctrl();
        let Some(s) = &c.desired.instances[i] else {
            return Ok(false);
        };
        if c.desired.selected.contains(&(i as u8))
            || self.applied.load(Acquire) < s.last_selection.load(Relaxed)
            || s.selected.load(Relaxed) != 0
            || s.owned.load(Relaxed) != 0
            || (!cut_tail && s.rendered.load(Relaxed))
        {
            return Ok(false);
        }
        let mut next = c.desired.clone();
        next.instances[i] = None;
        self.publish(next);
        Ok(true)
    }

    pub fn save_snapshot(&self, directory: &str) -> Result<(), Failure> {
        let c = self.ctrl();
        let bundle = Bundle::new(directory)?;
        let mut text = String::from("pool 1\n");
        for (i, slot) in c.desired.instances.iter().enumerate() {
            match slot {
                Some(inst) => {
                    text.push_str("1 ");
                    write_quoted(&mut text, &inst.name);
                    text.push('\n');
                    inst.host.save_snapshot(&bundle.temporary.join(i.to_string()).to_string_lossy())?;
                }
                None => text.push_str("0\n"),
            }
        }
        for &slot in &c.desired.selected {
            text.push_str(&slot.to_string());
            text.push(' ');
        }
        text.push('\n');
        state::write(&bundle.temporary.join("snapshot"), text.as_bytes())?;
        bundle.publish()
    }

    pub fn load_snapshot(&self, directory: &str) -> Result<(), Failure> {
        let data = state::read(&Path::new(directory).join("snapshot"), 4096)?;
        let mut r = Reader { text: &data, at: 0 };
        let bad = |m: &str| Failure::runtime(m);
        if r.word().as_deref() != Some(b"pool".as_slice()) || r.unsigned() != Some(1) {
            return Err(bad("Invalid instrument pool snapshot"));
        }
        let (have, rate, room, assets, active_outputs, base_path, base_id) = {
            let c = self.ctrl();
            let have: Vec<Arc<Plugin>> = c.desired.instances.iter().flatten().map(|s| s.host.clone()).collect();
            let (path, id) = self.base().descriptor(|d| (d.path.to_string_lossy().into_owned(), d.id.to_string_lossy().into_owned()));
            (have, c.rate, c.room, c.assets, c.active_outputs, path, id)
        };
        let mut next = Plan::empty();
        let mut reused = 0usize;
        let mut context = 1u32;
        for i in 0..CAPACITY {
            match r.unsigned() {
                Some(0) => continue,
                Some(1) => {}
                _ => return Err(bad("Invalid pool slot")),
            }
            let name_bytes = match r.quoted() {
                Some(b) if b.len() <= 63 && !b.contains(&0) => b,
                _ => return Err(bad("Invalid pool sound name")),
            };
            let name = String::from_utf8_lossy(&name_bytes).into_owned();
            let h = if reused < have.len() {
                let h = have[reused].clone();
                reused += 1;
                h
            } else {
                let loaded = Plugin::load(&base_path, &base_id, rate, self.frames, self.base().offline(), room, assets)?;
                if let Some(mask) = active_outputs {
                    loaded.set_active_outputs(mask);
                }
                Arc::new(loaded)
            };
            h.set_assets(assets);
            h.set_memory_room(room);
            let res = h.load_snapshot(&Path::new(directory).join(i.to_string()).to_string_lossy());
            h.set_memory_room(0);
            res?;
            Self::check_layout(self.base(), &h)?;
            h.service();
            let id = if i != 0 {
                let id = context;
                context += 1;
                id
            } else {
                0
            };
            next.instances[i] = Some(Arc::new(SlotInstance::new(h, id, name, self.frames)));
        }
        if next.instances[0].is_none() {
            return Err(bad("Missing default pool sound"));
        }
        for slot in &mut next.selected {
            match r.unsigned() {
                Some(n) if (n as usize) < CAPACITY && next.instances[n as usize].is_some() => *slot = n as u8,
                _ => return Err(bad("Invalid pool selection")),
            }
        }
        r.skip_space();
        if r.at < r.text.len() {
            return Err(bad("Trailing pool data"));
        }
        self.ctrl_mut().next_context = context;
        self.publish(next);
        Ok(())
    }

    // --- Audio thread implementation ---

    fn output_events(&self) -> &[Event] {
        let a = self.audio_ref();
        &a.output[..a.output_count as usize]
    }

    fn asleep(&self) -> bool {
        self.audio_ref().asleep
    }

    fn was_reset(&self) -> bool {
        self.audio_ref().reset
    }

    fn block_microseconds(&self) -> f64 {
        let a = self.audio_ref();
        // SAFETY: audio thread owns `current`.
        let plan = unsafe { &*a.current };
        plan.instances.iter().flatten().map(|s| s.host.block_microseconds()).sum()
    }

    fn append(sa: &mut SlotAudio, e: &Event) -> bool {
        let idx = sa.count as usize;
        if idx >= sa.events.len() {
            return false;
        }
        sa.events[idx] = *e;
        sa.count += 1;
        true
    }

    fn ended(&self, a: &mut AudioState, slot: &Slot, time: u32) {
        let idx = a.output_count as usize;
        if idx < a.output.len() {
            a.output[idx] = slot.note_end(time);
            a.output_count += 1;
        } else {
            self.drops.fetch_add(1, Relaxed);
            self.panic.store(true, Relaxed);
        }
    }

    fn silence(&self, a: &mut AudioState, plan: &Plan) {
        for s in plan.instances.iter().flatten() {
            s.host.panic();
            // SAFETY: audio thread only.
            let sa = unsafe { s.audio_mut() };
            sa.notes.clear();
            sa.count = 0;
            s.owned.store(0, Relaxed);
        }
        a.pedal = [[0; 16]; 16];
        let mut e = Event::note(false, -1, 0.0, 0, -1, -1);
        e.set_kind(NOTE_END);
        a.output[0] = e;
        a.output_count = 1;
    }

    fn route(&self, a: &mut AudioState, s: &SlotInstance, e: &Event) -> bool {
        // SAFETY: audio thread only.
        let sa = unsafe { s.audio_mut() };
        if e.space() == CORE_SPACE && e.kind() == NOTE_CHOKE && e.size() == NOTE_SIZE && e.valid() {
            let addr = e.address(NOTE_ID);
            let mut channels = [[false; 16]; 16];
            for i in sa.notes.used.iter() {
                let n = sa.notes.slot(i);
                if !sa.notes.takes_clap(n) && sa.notes.matches_slot(i, addr) {
                    channels[usize::from(n.port & 15)][(n.channel & 15) as usize] = true;
                }
            }
            for (p, row) in channels.iter().enumerate() {
                for (c, &hit) in row.iter().enumerate() {
                    if hit {
                        if !Self::append(sa, &Event::midi_at(0xb0 | c as u8, 120, 0, e.time(), p as u16)) {
                            return false;
                        }
                        for i in sa.notes.used.iter() {
                            if sa.notes.matches_slot(i, (-1, p as i16, c as i16, -1)) {
                                let n = *sa.notes.slot(i);
                                self.ended(a, &n, e.time());
                                sa.notes.drop_slot(i);
                            }
                        }
                    }
                }
            }
        }
        let mut next_note = a.next_note;
        let ok = sa.notes.route_pool(
            e,
            &mut next_note,
            &mut |out| {
                let idx = sa.count as usize;
                if idx >= sa.events.len() {
                    return false;
                }
                sa.events[idx] = *out;
                sa.count += 1;
                true
            },
            &mut |n, t| self.ended(a, n, t),
        );
        a.next_note = next_note;
        ok
    }

    /// # Safety
    /// Audio thread only; `outputs`, `events`, and `transport` obey `Instance::process`.
    unsafe fn process(
        &self,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        let a = self.audio_mut();
        a.output_count = 0;
        a.reset = false;
        if !outputs.is_null() {
            // SAFETY: caller provides `no` output channel pointers, each null or `frames` writable floats.
            let outs = unsafe { std::slice::from_raw_parts(outputs, no as usize) };
            for &ch in outs {
                if !ch.is_null() {
                    // SAFETY: `frames` writable floats.
                    unsafe { std::slice::from_raw_parts_mut(ch, frames as usize) }.fill(0.0);
                }
            }
        }
        if frames > self.frames || (count != 0 && events.is_null()) || count as usize > EVENT_CAPACITY {
            self.errors.fetch_add(1, Relaxed);
            self.panic.store(true, Relaxed);
            return false;
        }
        // Adopt pending plan if there is room in the retired queue.
        let head = self.retired_head.load(Relaxed);
        let tail = self.retired_tail.load(Acquire);
        if head.wrapping_sub(tail) < RETIRED_CAPACITY {
            let next = self.pending.swap(null_mut(), AcqRel);
            if !next.is_null() {
                self.retired[head % RETIRED_CAPACITY].store(a.current, Relaxed);
                self.retired_head.store(head + 1, Release);
                a.current = next;
            }
        }
        // SAFETY: audio thread owns `a.current` until retired or dropped.
        let plan = unsafe { &*a.current };
        for (i, slot) in plan.instances.iter().enumerate() {
            let Some(s) = slot else { continue };
            let mut mask = 0u32;
            for (c, &sel) in plan.selected.iter().enumerate() {
                if usize::from(sel) == i {
                    mask |= 1u32 << c;
                }
            }
            s.selected.store(mask, Relaxed);
            // SAFETY: audio thread only.
            let sa = unsafe { s.audio_mut() };
            sa.count = 0;
            if mask != 0 && !sa.running {
                sa.running = true;
                let ports = sa.notes.ports().min(16) as usize;
                for p in 0..ports {
                    for c in 0..16 {
                        let val = a.pedal[p][c];
                        if val != 0 {
                            let _ = self.route(a, s, &Event::midi_at(0xb0 | c as u8, 64, val, 0, p as u16));
                        }
                    }
                }
            }
        }
        if self.panic.swap(false, AcqRel) {
            self.silence(a, plan);
        }
        let mut ok = true;
        // SAFETY: caller provides `count` readable events (non-null checked above when count > 0).
        let evs = if count == 0 { &[] } else { unsafe { std::slice::from_raw_parts(events, count as usize) } };
        for event in evs {
            if !ok {
                break;
            }
            let size = event.size();
            let valid = (16..=64).contains(&size) && (event.space() != CORE_SPACE || event.valid());
            if !valid || event.time() >= frames {
                self.drops.fetch_add(1, Relaxed);
                ok = false;
                break;
            }
            // Non-core events (beat, harmony) go to every running instance.
            if event.space() != CORE_SPACE {
                for s in plan.instances.iter().flatten() {
                    // SAFETY: audio thread only.
                    if unsafe { s.audio_mut() }.running {
                        ok = self.route(a, s, event) && ok;
                    }
                }
                continue;
            }
            let kind = event.kind();
            if kind == NOTE_ON {
                let (_, port, channel, _) = event.address(NOTE_ID);
                if !(0..16).contains(&channel) || port < 0 || (port as u32) >= self.note_ports {
                    self.drops.fetch_add(1, Relaxed);
                    ok = false;
                    break;
                }
                let sel = usize::from(plan.selected[channel as usize]);
                if let Some(s) = &plan.instances[sel] {
                    ok = self.route(a, s, event);
                }
                continue;
            }
            if kind == MIDI {
                let (port, d) = event.midi_bytes();
                if port < 16 && (d[0] & 0xf0) == 0xb0 && d[1] == 64 {
                    a.pedal[usize::from(port)][usize::from(d[0] & 15)] = d[2];
                }
            }
            let mut channel: i16 = -1;
            let mut global_parameter = false;
            if kind == PARAM_VALUE || kind == PARAM_MOD {
                let (note_id, _, ch, key) = event.address(PARAM_NOTE);
                global_parameter = note_id < 0 && key < 0;
                channel = ch;
            }
            if kind == GESTURE_BEGIN || kind == GESTURE_END {
                global_parameter = true;
            }
            for (i, slot) in plan.instances.iter().enumerate() {
                let Some(s) = slot else { continue };
                // SAFETY: audio thread only.
                if !unsafe { s.audio_mut() }.running {
                    continue;
                }
                if global_parameter {
                    let selected = if channel < 0 {
                        s.selected.load(Relaxed) != 0
                    } else if (0..16).contains(&channel) {
                        usize::from(plan.selected[channel as usize]) == i
                    } else {
                        false
                    };
                    if !selected {
                        continue;
                    }
                }
                ok = self.route(a, s, event) && ok;
            }
        }
        if !ok {
            self.drops.fetch_add(1, Relaxed);
            self.silence(a, plan);
        }
        a.asleep = true;
        let (mut ran, mut resets) = (0u32, 0u32);
        for s in plan.instances.iter().flatten() {
            // SAFETY: audio thread only.
            let sa = unsafe { s.audio_mut() };
            if !sa.running {
                continue;
            }
            s.rendered.store(true, Relaxed);
            // SAFETY: audio thread, pre-allocated outputs and events, caller's transport.
            let rendered = unsafe {
                s.host.process(null(), 0, sa.outputs.as_ptr(), sa.outputs.len() as u32, frames, sa.events.as_ptr().cast(), sa.count, transport)
            };
            // A worker's late or busy block lost nothing (events_kept, RFC 0045): its notes go on.
            let lost = !rendered && !s.host.events_kept();
            if lost {
                s.host.panic();
            }
            let reset = lost || s.host.was_reset();
            ran += 1;
            if reset {
                resets += 1;
                for i in sa.notes.used.iter() {
                    let n = *sa.notes.slot(i);
                    self.ended(a, &n, 0);
                }
                sa.notes.clear();
            }
            if !outputs.is_null() {
                let mix_channels = (no as usize).min(sa.outputs.len());
                // SAFETY: caller's output pointers, `no` channels.
                let outs = unsafe { std::slice::from_raw_parts(outputs, mix_channels) };
                for (c, &dst_ptr) in outs.iter().enumerate() {
                    if !dst_ptr.is_null() {
                        // SAFETY: `frames` floats in caller's output.
                        let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, frames as usize) };
                        // SAFETY: `frames` floats in `sa.outputs[c]`.
                        let src = unsafe { std::slice::from_raw_parts(sa.outputs[c], frames as usize) };
                        for (d, &x) in dst.iter_mut().zip(src) {
                            *d += x;
                        }
                    }
                }
            }
            let emitted_raw = s.host.output_events();
            // SAFETY: both Event types are #[repr(C, align(8))] [u8; 64].
            let emitted = unsafe { std::slice::from_raw_parts(emitted_raw.as_ptr().cast::<Event>(), emitted_raw.len()) };
            for ev in emitted {
                if ev.space() == CORE_SPACE && ev.kind() == NOTE_END && ev.size() == NOTE_SIZE && ev.valid() {
                    let (end_id, end_port, end_ch, end_key) = ev.address(NOTE_ID);
                    for i in sa.notes.used.iter() {
                        let note = *sa.notes.slot(i);
                        if (end_id < 0 || end_id == note.id)
                            && (end_port < 0 || end_port == i16::from(note.port))
                            && (end_ch < 0 || end_ch == note.channel)
                            && (end_key < 0 || end_key == note.address_key)
                        {
                            self.ended(a, &note, ev.time());
                        }
                    }
                    sa.notes.ended(ev);
                }
            }
            s.owned.store(sa.notes.live(), Relaxed);
            a.asleep = a.asleep && s.host.asleep();
        }
        a.reset = ran != 0 && resets == ran;
        self.applied.store(plan.revision, Release);
        ok
    }
}

/// std::quoted in the classic locale: wrapped in double quotes, escaping `"` and `\`.
fn write_quoted(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
}

/// isspace in the classic locale: space, tab, LF, VT, FF or CR.
fn space(c: &u8) -> bool {
    matches!(c, b' ' | b'\t'..=b'\r')
}

/// What an istream in the classic locale reads, as PreparedInstrument::loadSnapshot reads it: words, unsigned numbers
/// and std::quoted strings, each after white space.
pub struct Reader<'a> {
    pub text: &'a [u8],
    pub at: usize,
}
impl Reader<'_> {
    pub fn skip_space(&mut self) {
        while self.text.get(self.at).is_some_and(space) {
            self.at += 1;
        }
    }
    pub fn word(&mut self) -> Option<Vec<u8>> {
        self.skip_space();
        let start = self.at;
        while self.text.get(self.at).is_some_and(|c| !space(c)) {
            self.at += 1;
        }
        (self.at > start).then(|| self.text[start..self.at].to_vec())
    }
    pub fn unsigned(&mut self) -> Option<u32> {
        self.skip_space();
        let negative = match self.text.get(self.at) {
            Some(b'-') => {
                self.at += 1;
                true
            }
            Some(b'+') => {
                self.at += 1;
                false
            }
            _ => false,
        };
        let start = self.at;
        let mut n: u32 = 0;
        let mut overflow = false;
        while let Some(d) = self.text.get(self.at).filter(|c| c.is_ascii_digit()) {
            match n.checked_mul(10).and_then(|n| n.checked_add(u32::from(d - b'0'))) {
                Some(v) => n = v,
                None => overflow = true,
            }
            self.at += 1;
        }
        if self.at == start || overflow {
            return None;
        }
        Some(if negative { n.wrapping_neg() } else { n })
    }
    pub fn quoted(&mut self) -> Option<Vec<u8>> {
        self.skip_space();
        if self.text.get(self.at) != Some(&b'"') {
            return self.word();
        }
        self.at += 1;
        let mut out = Vec::new();
        loop {
            let c = *self.text.get(self.at)?;
            self.at += 1;
            match c {
                b'"' => return Some(out),
                b'\\' => {
                    out.push(*self.text.get(self.at)?);
                    self.at += 1;
                }
                _ => out.push(c),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{write_quoted, Reader};

    #[test]
    fn quoted_round_trip() {
        let mut s = String::new();
        write_quoted(&mut s, r#"De"f \ault"#);
        assert_eq!(s, r#""De\"f \\ault""#);
        let mut r = Reader { text: s.as_bytes(), at: 0 };
        assert_eq!(r.quoted().as_deref(), Some(b"De\"f \\ault".as_slice()));
    }
}
