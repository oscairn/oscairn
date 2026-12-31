// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0021 slice 3: one native plugin instance shared by several sound contexts.
//! The graph renderer is already shared-context aware; this is its host and control state.

use crate::budget::Activity;
use crate::event::{Event, CORE_SPACE, PARAM_NOTE, PARAM_SIZE, PARAM_VALUE};
use crate::pool::Host;
use clap_sys::ext::params::{CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
use oscairn_clap_host::state::{self, Bundle};
use oscairn_clap_host::{precise, Failure, Port};
use oscairn_clap_sys::{oscairn_role::OSCAIRN_ROLE_OUTPUT_BUS, oscairn_sound_context_info_t, oscairn_sound_parameter_t};
use std::cell::UnsafeCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::Arc;
use std::time::{Duration, Instant};

const AUDIO_PORT_IS_MAIN: u32 = 1; // sound_context.cpp:62
const QUEUE_CAPACITY: usize = 256; // sound_context.h:162
const MAX_CHANNELS: u32 = 16; // sound_context.cpp:37
const MAX_BUSES: u32 = 32; // sound_context.cpp:60

/// The unsigned extraction in sound_context.cpp:209: a numeric prefix and any suffix left for the next extraction.
fn snapshot_version(token: &str) -> Option<(u32, bool)> {
    let bytes = token.as_bytes();
    let mut at = 0;
    let negative = bytes.first() == Some(&b'-');
    if negative || bytes.first() == Some(&b'+') {
        at += 1;
    }
    let first = at;
    let mut value = 0u32;
    while at < bytes.len() && bytes[at].is_ascii_digit() {
        value = value.checked_mul(10)?.checked_add(u32::from(bytes[at] - b'0'))?;
        at += 1;
    }
    if at == first {
        return None;
    }
    if negative {
        value = 0u32.wrapping_sub(value);
    }
    Some((value, at != bytes.len()))
}

/// Control-thread sound-context cache (`SoundContext::Engine`'s serviced, contexts and read).
#[derive(Default)]
struct Service {
    serviced: Option<Instant>,
    contexts: Vec<oscairn_sound_context_info_t>,
    read: u64,
}
impl Service {
    /// Apply a context read; false is the C++ catch path, leaving the old list and generation intact.
    fn refresh(&mut self, contexts: Result<Vec<oscairn_sound_context_info_t>, Failure>) -> bool {
        let Ok(contexts) = contexts else { return false };
        self.contexts = contexts;
        self.read = self.read.wrapping_add(1);
        true
    }
}




/// What several contexts share: the instance, its free channels and buses, and its graph identity.
pub struct Engine {
    pub host: Arc<Host>,
    pub bus_parameter: u32,
    pub channels: AtomicU32,
    pub buses: AtomicU32,
    pub group: Arc<u8>, // the graph's effect group of every node on this engine
    pub activity: Arc<Activity>,
    service: UnsafeCell<Service>,
    build: UnsafeCell<String>,
}

// SAFETY: `service` and `build` are accessed only by the control thread.
unsafe impl Send for Engine {}
// SAFETY: the audio thread never accesses either cell; its fields are atomics or shared immutable state.
unsafe impl Sync for Engine {}

impl Engine {
    pub fn new(host: Arc<Host>, bus_parameter: u32) -> Arc<Self> {
        Arc::new(Self {
            host,
            bus_parameter,
            channels: AtomicU32::new(0),
            buses: AtomicU32::new(0),
            group: Arc::default(),
            activity: Arc::default(),
            service: UnsafeCell::new(Service::default()),
            build: UnsafeCell::new(String::new()),
        })
    }

    /// The build this engine was formed from (`SoundContext::Engine::build`).
    pub fn build(&self) -> String {
        // SAFETY: control-thread-only identity, never read by the audio callback.
        unsafe { &*self.build.get() }.clone()
    }

    pub fn set_build(&self, build: String) {
        // SAFETY: control-thread-only formation, before the engine is offered for adoption.
        unsafe { *self.build.get() = build; }
    }

    /// `SoundContext::room`: free output buses, MIDI channels and native sound slots, whichever is least.
    pub fn room(&self) -> u32 {
        self.room_beside(self.host.sound_contexts().len() as u32)
    }

    /// Output buses available for sharing: `1 + context_bus_count` for draft-5 plugins (Main + internal
    /// stereo context buses), else the plugin's CLAP audio output port count (draft-4), capped at `MAX_BUSES`
    /// (the width of `Engine::buses`).
    pub fn available_buses(&self) -> u32 {
        let context_buses = self.host.context_bus_count();
        let raw = if context_buses > 0 {
            if self.host.ports(false, |ps| !ps.is_empty()) {
                1u32.saturating_add(context_buses)
            } else {
                0
            }
        } else {
            self.host.ports(false, |ps| ps.len() as u32)
        };
        raw.min(MAX_BUSES)
    }

    /// The same with the sounds it holds already read (`held`): a worker is not asked again.
    pub fn room_beside(&self, sounds: u32) -> u32 {
        let available = self.available_buses();
        let maximum = self.host.parameters(|ps| ps.iter().find(|p| p.id == self.bus_parameter).map(|p| p.maximum));
        let buses = maximum.map_or(0, |maximum| {
            u32::min(available, (maximum as u32).saturating_add(1)) // a hostile maximum must not overflow
        });
        let used_buses = self.buses.load(Relaxed).count_ones();
        let used_channels = self.channels.load(Relaxed).count_ones();
        let capacity = self.host.sound_context_capacity();
        buses
            .saturating_sub(used_buses)
            .min(MAX_CHANNELS.saturating_sub(used_channels))
            .min(capacity.saturating_sub(sounds))
    }

    pub fn free_channel(&self) -> Option<u16> {
        (0..MAX_CHANNELS as u16).find(|&c| self.channels.load(Relaxed) & (1u32 << c) == 0)
    }

    pub fn free_bus(&self) -> Option<u32> {
        let available = self.available_buses();
        (0..MAX_BUSES).find(|&b| b < available && self.buses.load(Relaxed) & (1u32 << b) == 0)
    }
}

struct Control {
    values: BTreeMap<u32, f64>,
    left: BTreeMap<u32, BTreeMap<u32, f64>>,
    mine: BTreeSet<u32>,
    own: u32,
    later: bool,
    shown: u64,
    seen: u64,
}

/// One node's channel, output bus and sound on an `Engine`.
pub struct SoundContext {
    pub engine: Arc<Engine>,
    pub channel: u16,
    pub bus: u32,
    sound: AtomicU32,
    port: Port,
    queue: UnsafeCell<Box<[Event]>>,
    head: AtomicU32,
    tail: AtomicU32,
    control: UnsafeCell<Control>,
}

// SAFETY: control methods exclusively own `control`; the audio thread only reads the atomics and queue.
// The engine host and its audio state follow the same control/audio split as every other Host.
unsafe impl Send for SoundContext {}
// SAFETY: as above; no audio-thread method touches `control`.
unsafe impl Sync for SoundContext {}

impl SoundContext {
    /// `SoundContext::busParameter`: the output-bus parameter required for sharing.
    pub fn bus_parameter(host: &Host) -> Option<u32> {
        let out_ports = host.ports(false, <[_]>::len);
        let has_buses = if host.context_bus_count() > 0 { out_ports >= 1 } else { out_ports >= 2 };
        if host.sound_context_mode() != "native"
            || !host.supports_state()
            || host.note_input_ports() == 0
            || host.note_output_ports() != 0
            || !host.ports(true, <[_]>::is_empty)
            || !has_buses
            || !host.saves_sounds()
        {
            return None;
        }
        host.parameters(|ps| {
            ps.iter()
                .find(|p| {
                    p.role == OSCAIRN_ROLE_OUTPUT_BUS
                        && p.flags & CLAP_PARAM_IS_STEPPED != 0
                        && p.flags & CLAP_PARAM_IS_READONLY == 0
                        && p.minimum == 0.0
                        && p.maximum >= 1.0
                })
                .map(|p| p.id)
        })
    }

    /// `SoundContext::lead`: an engine only for a native instrument playing one sound on every channel.
    pub fn lead(host: &Arc<Host>) -> Option<Arc<Engine>> {
        if matches!(&**host, Host::Context(_)) || !host.failure().is_empty() {
            return None;
        }
        let bus_parameter = Self::bus_parameter(host)?;
        if !host.sound_contexts().iter().any(|c| c.selected_channels == 0xffff) {
            return None;
        }
        Some(Engine::new(host.clone(), bus_parameter))
    }

    /// `SoundContext::SoundContext`: reserve a free channel and bus and select the sound there.
    pub fn new(engine: Arc<Engine>, channel: u16, bus: u32, sound: Option<u32>, later: bool) -> Result<Arc<Self>, String> {
        if channel >= MAX_CHANNELS as u16
            || bus >= MAX_BUSES
            || engine.channels.load(Relaxed) & (1u32 << channel) != 0
            || engine.buses.load(Relaxed) & (1u32 << bus) != 0
        {
            return Err("a shared engine's channel or output bus is taken or missing".into());
        }
        let ports = engine.host.ports(false, |ps| ps.to_vec());
        let main = ports.iter().find(|p| p.flags & AUDIO_PORT_IS_MAIN != 0).or_else(|| ports.first());
        let context_buses = engine.host.context_bus_count();
        let mut port = if context_buses > 0 {
            let Some(main_port) = main else {
                return Err("a shared engine's channel or output bus is taken or missing".into());
            };
            if bus > context_buses {
                return Err("a shared engine's channel or output bus is taken or missing".into());
            }
            if bus == 0 {
                main_port.clone()
            } else {
                Port { id: main_port.id, name: main_port.name.clone(), channels: 2, flags: AUDIO_PORT_IS_MAIN }
            }
        } else {
            let Some(port) = ports.get(bus as usize) else {
                return Err("a shared engine's channel or output bus is taken or missing".into());
            };
            port.clone()
        };
        port.flags |= AUDIO_PORT_IS_MAIN;
        if let Some(main_port) = main {
            port.id = main_port.id;
        }
        let values = engine.host.parameters(|ps| {
            ps.iter()
                .filter(|p| p.flags & CLAP_PARAM_IS_READONLY == 0)
                .map(|p| (p.id, engine.host.parameter_value(p.id)))
                .collect()
        });
        let mut this = SoundContext {
            engine: engine.clone(),
            channel,
            bus,
            sound: AtomicU32::new(sound.unwrap_or(0)),
            port: port.clone(),
            queue: UnsafeCell::new(vec![Event::default(); QUEUE_CAPACITY].into_boxed_slice()),
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            control: UnsafeCell::new(Control { values, left: BTreeMap::new(), mine: BTreeSet::new(), own: sound.unwrap_or(0), later: later && sound.is_some(), shown: 0, seen: 0 }),
        };
        engine.channels.fetch_or(1u32 << channel, Relaxed);
        engine.buses.fetch_or(1u32 << bus, Relaxed);
        if let Some(id) = sound {
            this.show_values(id);
            this.control.get_mut().mine.insert(id);
        } else {
            this.service();
            let contexts = engine.host.sound_contexts();
            let own = this.sound.load(Relaxed);
            this.control.get_mut().own = own;
            this.control.get_mut().mine.extend(contexts.iter().map(|c| c.id));
        }
        this.control.get_mut().values.insert(engine.bus_parameter, f64::from(bus));
        let selected = if sound.is_some() && !later {
            match engine.host.select_sound(sound.unwrap_or(0), channel as i16) {
                Ok(selected) => selected,
                Err(error) => {
                    engine.channels.fetch_and(!(1u32 << channel), Relaxed);
                    engine.buses.fetch_and(!(1u32 << bus), Relaxed);
                    return Err(error.message);
                }
            }
        } else {
            true
        };
        if !selected || !this.queue(engine.bus_parameter, f64::from(bus)) {
            engine.channels.fetch_and(!(1u32 << channel), Relaxed);
            engine.buses.fetch_and(!(1u32 << bus), Relaxed);
            return Err("the shared engine's sound could not be selected".into());
        }
        Ok(Arc::new(this))
    }

    fn control(&self) -> &Control {
        // SAFETY: control-thread exclusive access; audio methods do not read this state.
        unsafe { &*self.control.get() }
    }

    #[allow(clippy::mut_from_ref)]
    fn control_mut(&self) -> &mut Control {
        // SAFETY: control-thread exclusive access; audio methods do not write this state.
        unsafe { &mut *self.control.get() }
    }

    pub fn service(&self) {
        let now = Instant::now();
        let interval = crate::worker_host::service_interval_ms();
        // SAFETY: the engine's service cache is control-thread-only, as is this method.
        let refresh = unsafe { &*self.engine.service.get() }.serviced.is_none_or(|last| {
            interval <= 0 || now.duration_since(last) >= Duration::from_millis(interval as u64)
        });
        if refresh {
            {
                // SAFETY: the engine's service cache is control-thread-only, as is this method.
                let service = unsafe { &mut *self.engine.service.get() };
                service.serviced = Some(now); // sound_context.cpp:106, before the guarded read
            }
            self.engine.host.service();
            let contexts = self.engine.host.try_sound_contexts();
            // SAFETY: as above; no audio-thread method accesses the cache.
            let service = unsafe { &mut *self.engine.service.get() };
            if !service.refresh(contexts) {
                return;
            }
        }
        // SAFETY: control and service are separate control-thread cells.
        let (read, later, seen) = unsafe {
            let service = &*self.engine.service.get();
            let control = &*self.control.get();
            (service.read, control.later, control.seen)
        };
        if later || seen == read {
            return;
        }
        // SAFETY: as above; the audio thread does not read or write these cells.
        let control = unsafe { &mut *self.control.get() };
        control.seen = read;
        // SAFETY: as above; the audio thread does not read or write this cell.
        let contexts = unsafe { &(*self.engine.service.get()).contexts };
        for context in contexts {
            if context.selected_channels >> self.channel & 1 != 0 {
                self.sound.store(context.id, Relaxed);
                control.own = context.id;
            }
        }
    }

    pub fn sound(&self) -> u32 {
        self.sound.load(Relaxed)
    }

    /// SoundContext::own: this node's own sound, whichever is selected on its channel.
    pub fn own(&self) -> u32 {
        self.control().own
    }

    pub fn port(&self) -> &Port {
        &self.port
    }

    /// The lowest-numbered context is the engine's lead and reports its figures once.
    pub fn leads(&self) -> bool {
        self.engine.channels.load(Relaxed) & ((1u32 << self.channel) - 1) == 0
    }

    pub fn value_revision(&self) -> u64 {
        let revision = self.engine.host.value_rescans();
        if revision == u64::MAX {
            revision
        } else {
            revision.saturating_add(self.control().shown)
        }
    }

    pub fn parameter_value(&self, id: u32) -> f64 {
        self.control().values.get(&id).copied().unwrap_or_else(|| self.engine.host.parameter_value(id))
    }

    pub fn set_parameter(&self, id: u32, value: f64) -> bool {
        if !self.control().values.contains_key(&id) || !value.is_finite() {
            return false;
        }
        if id == self.engine.bus_parameter {
            return value == f64::from(self.bus);
        }
        if !self.queue(id, value) {
            return false;
        }
        self.control_mut().values.insert(id, value);
        true
    }

    pub fn parameter_gesture(&self, id: u32, begin: bool) -> bool {
        self.engine.host.parameter_gesture(id, begin)
    }

    pub fn keeps_bus(&self, id: u32) -> bool {
        id == self.engine.bus_parameter
    }

    fn show_values(&self, id: u32) -> bool {
        let values = self.engine.host.sound_values(id);
        for value in &values {
            if let Some(shown) = self.control_mut().values.get_mut(&value.id) {
                *shown = value.value;
            }
        }
        self.control_mut().shown += 1;
        !values.is_empty()
    }

    #[allow(clippy::too_many_arguments)] // the C++ signature, argument for argument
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
        let mut own: Vec<oscairn_sound_parameter_t> = values.iter().map(|p| oscairn_sound_parameter_t { id: p.id, value: p.value }).collect();
        own.retain(|p| p.id != self.engine.bus_parameter);
        if preset.is_empty() && state.is_empty() {
            own.push(oscairn_sound_parameter_t { id: self.engine.bus_parameter, value: f64::from(self.bus) });
        }
        let id = self.engine.host.prepare_sound(name, &own, state, preset, sfz, library, directory)?;
        self.control_mut().mine.insert(id);
        Ok(id)
    }

    /// Select a sound deferred by the context constructor (`SoundContext::select`).
    pub fn select(&self) -> Result<bool, Failure> {
        if !self.control().later {
            return Ok(true);
        }
        let own = self.control().own;
        if !self.engine.host.select_sound(own, self.channel as i16)? {
            return Ok(false);
        }
        self.control_mut().later = false;
        Ok(true)
    }

    pub fn select_sound(&self, id: u32, _channel: i16) -> Result<bool, Failure> {
        let shown = self.control().values.clone();
        let previous = self.control().left.get(&id).cloned();
        if !self.show_values(id) {
            if let Some(left) = previous {
                self.control_mut().values = left;
            }
        }
        self.control_mut().values.insert(self.engine.bus_parameter, f64::from(self.bus));
        if !self.engine.host.select_sound(id, self.channel as i16)? {
            self.control_mut().values = shown;
            return Ok(false);
        }
        {
            let control = self.control_mut();
            let own = control.own;
            if own != id {
                control.left.insert(own, shown.clone());
            }
            control.left.remove(&id);
            control.own = id;
            control.later = false;
            control.mine.insert(id);
        }
        self.sound.store(id, Relaxed);
        self.queue(self.engine.bus_parameter, f64::from(self.bus));
        Ok(true)
    }

    pub fn discard_sound(&self, id: u32, cut_tail: bool) -> Result<bool, Failure> {
        if !self.control().mine.contains(&id) || !self.engine.host.discard_sound(id, cut_tail)? {
            return Ok(false);
        }
        self.control_mut().mine.remove(&id);
        self.control_mut().left.remove(&id);
        Ok(true)
    }

    pub fn sound_contexts(&self) -> Vec<oscairn_sound_context_info_t> {
        let own = self.control().own;
        let mine = &self.control().mine;
        let channel = self.channel;
        let mut all: Vec<_> = self
            .engine
            .host
            .sound_contexts()
            .into_iter()
            .filter(|c| mine.contains(&c.id) || c.id == own)
            .collect();
        for context in &mut all {
            context.selected_channels = if context.selected_channels >> channel & 1 != 0 { 0xffff } else { 0 };
        }
        all
    }

    pub fn sound_values(&self, id: u32) -> Vec<oscairn_sound_parameter_t> {
        self.engine.host.sound_values(id)
    }

    /// SoundContext::setValues: change only this node's shown values, never its bus.
    fn set_values(&self, values: &BTreeMap<u32, f64>) {
        let control = self.control_mut();
        for (&id, &value) in values {
            if id != self.engine.bus_parameter {
                if let Some(shown) = control.values.get_mut(&id) {
                    *shown = value;
                }
            }
        }
        control.shown += 1;
    }

    /// SoundContext::saveSnapshot: this node's values, in the parameter-snapshot layout.
    pub fn save_snapshot(&self, directory: &str) -> Result<(), Failure> {
        let bundle = Bundle::new(directory)?; // sound_context.cpp:194-201
        let mut text = String::from("parameters 1\n");
        for (&id, &value) in &self.control().values {
            text.push_str(&format!("{id} {}\n", precise(value)));
        }
        state::write(&bundle.temporary.join("snapshot"), text.as_bytes())?;
        bundle.publish()
    }

    /// SoundContext::loadSnapshot: read and validate this node's parameter snapshot.
    pub fn load_snapshot(&self, directory: &str) -> Result<(), Failure> {
        let data = state::read(&Path::new(directory).join("snapshot"), 2 * 1024 * 1024)?; // sound_context.cpp:204-216
        let text = String::from_utf8_lossy(&data);
        let mut words = text.split_ascii_whitespace();
        let kind = words.next().unwrap_or_default();
        let version = words.next().unwrap_or_default();
        let header = snapshot_version(version);
        if kind != "parameters" || header.is_none_or(|(version, _)| version != 1) {
            return Err(Failure::runtime("Invalid shared sound snapshot"));
        }
        let mismatch = || Failure::runtime("Shared sound snapshot does not match the plugin");
        if header.is_some_and(|(_, suffix)| suffix) {
            return Err(mismatch());
        }
        let mut values = BTreeMap::new();
        while let Some(id) = words.next() {
            let id = id.parse::<u32>().map_err(|_| mismatch())?;
            let value = words.next().and_then(|v| v.parse::<f64>().ok()).ok_or_else(mismatch)?;
            if !value.is_finite() || !self.control().values.contains_key(&id) || values.contains_key(&id) {
                return Err(mismatch());
            }
            values.insert(id, value);
        }
        self.set_values(&values);
        Ok(())
    }

    fn queue(&self, id: u32, value: f64) -> bool {
        let head = self.head.load(Relaxed);
        // SAFETY: the control thread is the queue's only writer; the audio thread reads it through take_parameters.
        let queue = unsafe { &mut *self.queue.get() };
        if head.wrapping_sub(self.tail.load(Acquire)) == queue.len() as u32 {
            return false;
        }
        let mut event = Event::header(PARAM_SIZE, 0, CORE_SPACE, PARAM_VALUE, 0);
        event.set_u32(16, id);
        event.set_address(PARAM_NOTE, -1, -1, self.channel as i16, -1); // clap_event_param_value_t: channel, then key (sound_context.cpp:187-188)
        event.set_f64(48, value);
        if let Some(slot) = queue.get_mut((head as usize) % queue.len()) {
            *slot = event;
        }
        self.head.store(head.wrapping_add(1), Release);
        true
    }

    /// Drain this context's fixed parameter queue on the audio thread, without allocating or locking.
    pub fn take_parameters(&self, mut emit: impl FnMut(&Event) -> bool) {
        let mut tail = self.tail.load(Relaxed);
        let head = self.head.load(Acquire);
        // SAFETY: the queue outlives the plan using it; only its atomic indices change during the block.
        let queue = unsafe { &*self.queue.get() };
        while tail != head {
            if let Some(event) = queue.get((tail as usize) % queue.len()) {
                let _ = emit(event); // sound_context.h:84-91: the emit result is ignored
            }
            tail = tail.wrapping_add(1);
            self.tail.store(tail, Release);
        }
    }
}

impl Drop for SoundContext {
    fn drop(&mut self) {
        self.engine.channels.fetch_and(!(1u32 << self.channel), Relaxed);
        self.engine.buses.fetch_and(!(1u32 << self.bus), Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(id: u32) -> oscairn_sound_context_info_t {
        oscairn_sound_context_info_t { id, name: [0; 64], selected_channels: 0, active_voices: 0, idle: false }
    }

    #[test]
    fn failed_context_read_keeps_the_service_cache() {
        let mut service = Service { serviced: None, contexts: vec![context(1)], read: 7 };
        assert!(!service.refresh(Err(Failure::runtime("worker failed"))));
        assert_eq!(service.read, 7);
        assert_eq!(service.contexts.first().map(|c| c.id), Some(1));
        assert!(service.refresh(Ok(vec![context(2)])));
        assert_eq!(service.read, 8);
        assert_eq!(service.contexts.first().map(|c| c.id), Some(2));
        assert!(service.refresh(Ok(Vec::new())));
        assert!(service.contexts.is_empty());
        assert_eq!(service.read, 9);
    }

    #[test]
    fn selection_errors_keep_their_identity() {
        use oscairn_clap_host::{Descriptor, Instance, StandInPlugin};

        let host = Arc::new(Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor::default(),
            inputs: Vec::new(),
            outputs: vec![Port { id: 7, name: Default::default(), channels: 2, flags: AUDIO_PORT_IS_MAIN }],
            note_inputs: 1,
            note_outputs: 0,
            parameters: Vec::new(),
            reason: String::new(),
        })));
        let engine = Engine::new(host, 99);
        let result = SoundContext::new(engine, 0, 0, Some(1), false);
        assert!(result.is_err(), "a host without native sound contexts must refuse selection");
        let error = result.err().unwrap_or_default();
        assert!(error.contains("Plugin has no native sound contexts"), "{error}");
    }

    #[test]
    fn missing_bus_parameter_means_no_room() {
        use oscairn_clap_host::{Descriptor, Instance, StandInPlugin};

        let host = Host::wrap(
            Instance::stand_in(StandInPlugin {
                descriptor: Descriptor::default(),
                inputs: Vec::new(),
                outputs: vec![Port { id: 7, name: Default::default(), channels: 2, flags: AUDIO_PORT_IS_MAIN }],
                note_inputs: 1,
                note_outputs: 0,
                parameters: Vec::new(),
                reason: String::new(),
            }),
            48000.0,
            256,
        );
        let engine = Engine::new(Arc::new(host), 99);
        assert_eq!(engine.room(), 0, "sound_context.cpp:33-37 gives no buses without the parameter");
    }

    #[test]
    fn available_buses_caps_at_max_buses() {
        use oscairn_clap_host::{Descriptor, Instance, StandInPlugin};

        let outputs: Vec<Port> = (0..48)
            .map(|id| Port { id, name: Default::default(), channels: 2, flags: if id == 0 { AUDIO_PORT_IS_MAIN } else { 0 } })
            .collect();
        let host = Arc::new(Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor::default(),
            inputs: Vec::new(),
            outputs,
            note_inputs: 1,
            note_outputs: 0,
            parameters: Vec::new(),
            reason: String::new(),
        })));
        let engine = Engine::new(host, 99);
        assert_eq!(engine.available_buses(), MAX_BUSES, "available_buses must never exceed MAX_BUSES (32-bit mask)");
    }
}
