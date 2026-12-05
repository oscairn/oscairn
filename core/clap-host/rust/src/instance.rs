// SPDX-License-Identifier: AGPL-3.0-or-later
//! A CLAP plugin loaded in this process, for Rust callers (the plugin worker, core/engine/rust/src/worker): what
//! plugin_host.cpp's ClapHost does over clap_host.h's rust_clap_* calls, as direct calls into the host, its C++
//! exceptions as Failures of the same kind and message.
use crate::bindings::oscairn_clap_assets;
use crate::event::Event;
use crate::host::{self, *};
use crate::more;
use crate::state::{self, Bundle};
use clap_sys::events::clap_event_transport;
use clap_sys::ext::note_ports::CLAP_NOTE_DIALECT_CLAP;
use clap_sys::ext::params::{CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
use oscairn_clap_sys::*;
use std::ffi::CString;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering::*};

/// One plugin instance and its host, freed when dropped (rust_clap_free).
pub struct Instance(H);
// SAFETY: the host's threads are its own to keep (clap_host.h): its main thread is the first to make a control call, the
// audio thread the one calling process; an Instance moves to the thread that keeps it, as ClapHost's pointer does.
unsafe impl Send for Instance {}
// SAFETY: as above; each method is the rust_clap_* call it names, on the thread clap_host.h names for it.
unsafe impl Sync for Instance {}

/// kick::clap::Statistics, the fields a worker hands on.
#[derive(Clone, Copy, Default)]
pub struct Statistics {
    pub blocks: u64,
    pub dropped_events: u64,
    pub process_errors: u64,
    pub last_microseconds: f64,
    pub maximum_microseconds: f64,
    pub deadline_misses: u64,
    pub control_silences: u64,
    pub idle_blocks: u64,
}

impl Drop for Instance {
    fn drop(&mut self) {
        crate::free(self.0);
    }
}

impl Instance {
    /// oscairn::loadPlugin for a CLAP plugin in this process (rust_clap_new).
    pub fn load(path: &str, id: &str, rate: f64, frames: u32, offline: bool, memory_room: u64) -> Result<Instance, Failure> {
        if path.contains('\0') || id.contains('\0') {
            return Err(Failure::invalid("Plugin path and ID must not contain NUL bytes"));
        }
        let id = CString::new(id).unwrap_or_default();
        crate::load_plugin(path.to_owned(), &id, rate, frames, offline, memory_room).map(Instance)
    }
    /// A native effect context made from this instance (rust_clap_effect_context).
    pub fn effect_context(&self) -> Result<Instance, Failure> {
        more::effect_context(self.0).map(Instance)
    }
    fn h(&self) -> H {
        self.0
    }

    // ---- The description: read where it is kept, always the current one (ClapHost's copy is refreshed after each call) ----
    pub fn descriptor<R>(&self, f: impl FnOnce(&Descriptor) -> R) -> R {
        self.0.info.with(|d| f(d))
    }
    pub fn parameters<R>(&self, f: impl FnOnce(&[Parameter]) -> R) -> R {
        self.0.param_info.with(|p| f(p))
    }
    pub fn ports<R>(&self, input: bool, f: impl FnOnce(&[Port]) -> R) -> R {
        if input {
            self.0.inputs.with(|p| f(p))
        } else {
            self.0.outputs.with(|p| f(p))
        }
    }
    pub fn note_input_ports(&self) -> u32 {
        self.0.note_inputs.with(|v| v.len()) as u32
    }
    pub fn note_output_ports(&self) -> u32 {
        self.0.note_outputs.with(|v| v.len()) as u32
    }
    pub fn uses_clap_notes(&self, port: u32) -> bool {
        self.0.note_inputs.with(|v| v.get(port as usize).is_some_and(|p| p.supported_dialects & CLAP_NOTE_DIALECT_CLAP != 0))
    }
    pub fn takes_sysex(&self) -> bool {
        self.0.note_inputs.with(|v| midi_port(v))
    }
    pub fn emits_sysex(&self) -> bool {
        self.0.note_outputs.with(|v| midi_port(v))
    }
    pub fn supports_state(&self) -> bool {
        supports_state(&self.0)
    }
    pub fn sound_context_capacity(&self) -> u32 {
        let h = self.h();
        h.sounds.get().map_or(0, |x| h.live().call(x.capacity, ()))
    }
    pub fn has_window(&self) -> bool {
        !self.0.gui_api.get().is_null()
    }
    pub fn prepares_snapshots(&self) -> bool {
        !self.0.sound_snapshots.is_null()
    }
    pub fn rings_out(&self) -> bool {
        self.0.ring_out_channels.get() != 0
    }
    pub fn saves_sounds(&self) -> bool {
        more::saves_sounds(&self.0)
    }
    pub fn voice_budget(&self) -> bool {
        !self.0.voice_budget.is_null()
    }
    pub fn honors_volume(&self) -> bool {
        self.0.honors_volume.get()
    }
    pub fn wants_events(&self) -> u32 {
        wants_events(&self.0)
    }
    /// The description's version: moves when a rescan or a restart changed it (PluginHost::parameterRevision).
    pub fn revision(&self) -> u64 {
        self.0.metadata_version.get()
    }
    /// Values read again with no output events (PluginHost::valueRevision).
    pub fn value_rescans(&self) -> u64 {
        self.0.value_rescans.load(Acquire)
    }

    // ---- Control calls: the main thread's ----
    pub fn service(&self) {
        service(self.0)
    }
    pub fn reset(&self) -> bool {
        host::reset(self.0);
        true
    }
    pub fn reconfigure(&self, rate: f64, frames: u32) -> Result<(), Failure> {
        let h = self.h();
        if reconfigure(h, rate, frames) {
            Ok(())
        } else {
            Err(Failure::runtime(h.message.with(|m| m.clone())))
        }
    }
    pub fn set_memory_room(&self, bytes: u64) {
        self.0.memory_room.set(bytes)
    }
    pub fn set_active_outputs(&self, ports: u64) {
        set_active_outputs(&self.0, ports)
    }
    /// Where the plugin resolves sound assets, copied; None: nowhere.
    pub fn set_assets(&self, assets: Option<oscairn_clap_assets>) {
        self.0.assets.set(assets)
    }
    pub fn show_window(&self, show: bool, title: &str) -> Result<(), Failure> {
        let h = self.h();
        let failed = || Failure::runtime(h.message.with(|m| m.clone()));
        if !main(&h) {
            return Err(failed());
        }
        if !show {
            if !h.plugin.get().is_null() {
                destroy_gui(h)
            }
            return Ok(());
        }
        if h.plugin.get().is_null() || h.gui_api.get().is_null() {
            return Err(Failure::runtime("Plugin has no window here"));
        }
        let title = CString::new(title.split('\0').next().unwrap_or_default()).unwrap_or_default();
        show_gui(h, &title).inspect_err(|_| destroy_gui(h)).map_err(Failure::runtime)
    }
    pub fn declared_memory(&self) -> Option<oscairn_memory_t> {
        let h = self.h();
        (!h.plugin.get().is_null() && h.has_declared.get()).then(|| h.declared.get())
    }
    pub fn effect_resources(&self) -> Option<oscairn_effect_resources_t> {
        let p = self.0.instance()?;
        let e = p.ext::<oscairn_plugin_effect_contexts_t>(ids::OSCAIRN_EXT_EFFECT_CONTEXTS);
        // SAFETY: plain old data, all zeros valid.
        let mut r: oscairn_effect_resources_t = unsafe { std::mem::zeroed() };
        e.and_then(|e| e.resources).is_some_and(|f| p.call(f, (&mut r as *mut _,))).then_some(r)
    }
    pub fn parameter_text(&self, id: u32, value: f64) -> Vec<u8> {
        parameter_text(&self.0, id, value)
    }
    pub fn set_parameter(&self, id: u32, value: f64) -> bool {
        set_parameter(&self.0, id, value)
    }
    pub fn parameter_gesture(&self, id: u32, begin: bool) -> bool {
        parameter_gesture(&self.0, id, begin)
    }
    pub fn send_event(&self, e: &Event) -> bool {
        enqueue(&self.0, e)
    }
    pub fn pop_output(&self) -> Option<Event> {
        pop_output(&self.0)
    }
    pub fn save_state(&self, directory: &str) -> Result<(), Failure> {
        more::save_state_files(self.0, directory)
    }
    pub fn load_state(&self, directory: &str) -> Result<(), Failure> {
        more::load_state_files(self.0, directory)
    }
    /// A CLAP preset by its URI (clap-preset:KIND:LOCATION#LOAD_KEY), as ClapHost::loadPreset.
    pub fn load_preset(&self, uri: &str) -> Result<(), Failure> {
        let (kind, location, key) = preset_from(uri)?;
        let h = self.h();
        let (location, key) = (CString::new(location).unwrap_or_default(), CString::new(key).unwrap_or_default());
        if more::load_preset(h, kind, &location, &key) {
            Ok(())
        } else {
            Err(Failure::runtime(h.message.with(|m| m.clone())))
        }
    }
    /// The plugin's asset references: library, path, sha256, optional.
    pub fn asset_dependencies(&self) -> Result<Vec<(String, String, String, bool)>, Failure> {
        let mut all = Vec::new();
        let s = |c: &std::ffi::CStr| c.to_string_lossy().into_owned();
        more::asset_dependencies(&self.0, |l, p, h, o| all.push((s(l), s(p), s(h), o)))?;
        Ok(all)
    }
    pub fn sound_contexts(&self) -> Vec<oscairn_sound_context_info_t> {
        more::sound_contexts(&self.0)
    }
    /// ClapHost::prepareSound: from a preset URI alone, or from parameters, an SFZ patch and its library and directory.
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
        if !preset.is_empty() {
            if !state.is_empty() || !values.is_empty() || !sfz.is_empty() || !library.is_empty() || !directory.is_empty() {
                return Err(Failure::invalid("A native sound from a preset takes nothing else"));
            }
            let (kind, location, key) = preset_from(preset)?;
            return more::prepare_preset(&self.0, cstr_text(name), kind, cstr_text(&location), cstr_text(&key));
        }
        if !state.is_empty() {
            return Err(Failure::invalid("Native contexts accept parameter, SFZ or preset patches only"));
        }
        more::prepare_sound(&self.0, cstr_text(name), values, cstr_text(sfz), cstr_text(library), cstr_text(directory))
    }
    pub fn select_sound(&self, id: u32, channel: i16) -> Result<bool, Failure> {
        more::select_sound(&self.0, id, channel)
    }
    pub fn discard_sound(&self, id: u32) -> Result<bool, Failure> {
        more::discard_sound(&self.0, id)
    }
    pub fn choke_retiring(&self) -> bool {
        more::choke_retiring(&self.0)
    }
    pub fn prepare_snapshot(&self, directory: &str) -> Result<[u32; 16], Failure> {
        more::prepare_snapshot_files(&self.0, cstr_text(directory))
    }
    pub fn save_sound(&self, id: u32, directory: &str) -> Result<(), Failure> {
        more::save_sound_files(self.0, id, cstr_text(directory))
    }
    pub fn sound_values(&self, id: u32) -> Vec<oscairn_sound_parameter_t> {
        more::sound_values(&self.0, id)
    }

    /// ClapHost::saveSnapshot over PluginHost::saveSnapshot: the whole state where the plugin saves one, else its writable
    /// parameters as text, in a bundle published at `directory`.
    pub fn save_snapshot(&self, directory: &str) -> Result<(), Failure> {
        let capacity = self.sound_context_capacity();
        if capacity != 0 && !(exclusive_state(&self.0) && self.supports_state()) {
            return Err(Failure::runtime("Native engine has no complete sound-context snapshot interface"));
        }
        if capacity != 0 && !self.supports_state() {
            return Err(Failure::runtime("Plugin cannot snapshot all native sounds"));
        }
        let bundle = Bundle::new(directory)?;
        let mut out = String::new();
        if self.supports_state() {
            self.save_state(&bundle.temporary.join("state").to_string_lossy())?;
            out += "state 1\n";
        } else {
            let writable = self.parameters(|p| p.iter().filter(|p| p.flags & CLAP_PARAM_IS_READONLY == 0).map(|p| p.id).collect::<Vec<_>>());
            if writable.len() > MAX_EVENTS {
                return Err(Failure::runtime("Parameter-only snapshots support at most 2048 writable parameters"));
            }
            out += "parameters 1\n";
            for id in writable {
                let value = self.parameter_value(id);
                if !value.is_finite() {
                    return Err(Failure::runtime("Nonfinite plugin parameter"));
                }
                out += &format!("{id} {}\n", precise(value));
            }
        }
        state::write(&bundle.temporary.join("snapshot"), out.as_bytes())?;
        bundle.publish()
    }
    /// PluginHost::loadSnapshot.
    pub fn load_snapshot(&self, directory: &str) -> Result<(), Failure> {
        let data = state::read(&Path::new(directory).join("snapshot"), 2 * 1024 * 1024)?;
        let text = String::from_utf8_lossy(&data);
        let mut words = text.split_ascii_whitespace();
        let kind = words.next().unwrap_or_default();
        if words.next().and_then(|v| v.parse::<u32>().ok()) != Some(1) {
            return Err(Failure::runtime("Invalid plugin snapshot version"));
        }
        if kind == "state" {
            if words.next().is_some() {
                return Err(Failure::runtime("Trailing snapshot data"));
            }
            return self.load_state(&Path::new(directory).join("state").to_string_lossy());
        }
        if kind != "parameters" || self.sound_context_capacity() != 0 {
            return Err(Failure::runtime("Unsupported parameter-only snapshot"));
        }
        let mut values: Vec<(u32, f64)> = Vec::new();
        let invalid = || Failure::runtime("Invalid parameter snapshot");
        while let Some(id) = words.next() {
            let id = id.parse::<u32>().map_err(|_| invalid())?;
            let value = words.next().and_then(|v| v.parse::<f64>().ok()).ok_or_else(invalid)?;
            if values.len() >= MAX_EVENTS || !value.is_finite() {
                return Err(invalid());
            }
            let fits = self.parameters(|all| {
                all.iter().find(|p| p.id == id).is_some_and(|p| {
                    p.flags & CLAP_PARAM_IS_READONLY == 0
                        && value >= p.minimum
                        && value <= p.maximum
                        && (p.flags & CLAP_PARAM_IS_STEPPED == 0 || value == value.trunc())
                })
            });
            if !fits || values.iter().any(|v| v.0 == id) {
                return Err(Failure::runtime("Snapshot parameter does not match plugin"));
            }
            values.push((id, value));
        }
        if values.len() != self.parameters(|p| p.iter().filter(|p| p.flags & CLAP_PARAM_IS_READONLY == 0).count()) {
            return Err(Failure::runtime("Incomplete parameter snapshot"));
        }
        for (id, value) in values {
            if !self.set_parameter(id, value) {
                return Err(Failure::runtime("Snapshot parameter queue full"));
            }
        }
        Ok(())
    }

    // ---- The audio thread's, and any thread's reads ----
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
        // SAFETY: the caller's.
        unsafe { host::process(self.0, inputs, ni, outputs, no, frames, events, count, transport) }
    }
    pub fn panic(&self) {
        panic(&self.0)
    }
    pub fn parameter_value(&self, id: u32) -> f64 {
        let h = self.h();
        let i = param_index(&h, id);
        if i < h.param_info.with(|v| v.len()) {
            h.param_values.with(|v| f64::from_bits(v[i].load(Relaxed)))
        } else {
            0.0
        }
    }
    pub fn parameter_reports(&self) -> u64 {
        self.0.parameter_reports.load(Acquire)
    }
    /// The last block's output events.
    pub fn output_events(&self) -> &[Event] {
        let n = (self.0.published_output_count.get() as usize).min(MAX_BLOCK_EVENTS);
        let events = self.0.block_output.with(|o| o.as_ptr());
        // SAFETY: the audio thread's block output, n of them, read on it between blocks, as rust_clap_output_events lends it.
        unsafe { std::slice::from_raw_parts(events, n) }
    }
    pub fn output_event_drops(&self) -> u64 {
        self.0.output_drops.load(SeqCst)
    }
    pub fn statistics(&self) -> Statistics {
        let h = self.h();
        let f = |a: &std::sync::atomic::AtomicU64| f64::from_bits(a.load(SeqCst));
        Statistics {
            blocks: h.blocks.load(SeqCst),
            dropped_events: h.dropped.load(SeqCst),
            process_errors: h.errors.load(SeqCst),
            last_microseconds: f(&h.last_us),
            maximum_microseconds: f(&h.max_us),
            deadline_misses: h.deadline_misses.load(SeqCst),
            control_silences: h.control_silences.load(SeqCst),
            idle_blocks: h.idle_blocks.load(SeqCst),
        }
    }
    pub fn asleep(&self) -> bool {
        self.0.sleeping.load(SeqCst)
    }
    pub fn restful(&self) -> bool {
        restful(&self.0)
    }
    pub fn rested(&self, frames: u32, blocks: u32) {
        rested(&self.0, frames, blocks)
    }
    /// # Safety
    /// mirror outlives its setting, or is null.
    pub unsafe fn mirror_wake(&self, mirror: *const AtomicU32) {
        // SAFETY: the caller's.
        unsafe { mirror_wake(&self.0, mirror) }
    }
    pub fn was_reset(&self) -> bool {
        self.0.reset_in_process.get()
    }
    pub fn set_voice_limits(&self, limit: u32, contexts: &[oscairn_voice_budget_context_t]) {
        // SAFETY: contexts holds its length.
        unsafe { set_voice_limits(&self.0, limit, contexts.as_ptr(), contexts.len() as u32) }
    }
    /// The active voices, their cost and the notes sounding (null and 0: none).
    pub fn voice_report(&self) -> (u32, f64, *const oscairn_voice_budget_note_t, u32) {
        let (mut cost, mut notes, mut count) = (0.0, std::ptr::null(), 0);
        let voices = voice_report(&self.0, &mut cost, &mut notes, &mut count);
        (voices, cost, notes, count)
    }
    pub fn importance_report(&self) -> (*const oscairn_voice_budget_importance_t, u32) {
        let mut lists = std::ptr::null();
        let n = importance_report(&self.0, &mut lists);
        (lists, n)
    }
}

/// A string as the C call takes it: up to its first NUL.
fn cstr_text(s: &str) -> &str {
    s.split('\0').next().unwrap_or_default()
}

/// A preset URI's parts (plugin_host.cpp's presetFrom): clap-preset:KIND:LOCATION#LOAD_KEY, percent-decoded.
fn preset_from(uri: &str) -> Result<(u32, String, String), Failure> {
    const SCHEME: &str = "clap-preset:";
    let not_one = || Failure::invalid("Not a CLAP preset URI");
    let colon = uri.get(SCHEME.len()..).and_then(|r| r.find(':')).map(|i| i + SCHEME.len());
    let (Some(colon), Some(hash)) = (colon, uri.find('#')) else { return Err(not_one()) };
    if !uri.starts_with(SCHEME) || hash < colon {
        return Err(not_one());
    }
    let kind = match &uri[SCHEME.len()..colon] {
        "0" => 0,
        "1" => 1,
        _ => return Err(Failure::invalid("Invalid preset location kind")),
    };
    Ok((kind, decode_part(&uri[colon + 1..hash])?, decode_part(&uri[hash + 1..])?))
}
fn decode_part(s: &str) -> Result<String, Failure> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'%' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let hex = |c: u8| (c as char).to_digit(16);
        match (b.get(i + 1).and_then(|&c| hex(c)), b.get(i + 2).and_then(|&c| hex(c))) {
            (Some(h), Some(l)) if i + 2 < b.len() => out.push((h * 16 + l) as u8),
            _ => return Err(Failure::invalid("Invalid preset URI")),
        }
        i += 3;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// A double as an ostream at setprecision(17) writes it (printf's %.17g).
pub fn precise(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let e = format!("{v:.16e}"); // 17 significant digits, correctly rounded, as printf rounds
    let (mantissa, exponent) = e.split_once('e').unwrap_or((&e, "0"));
    let x: i32 = exponent.parse().unwrap_or(0);
    let trim = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s };
    if (-4..17).contains(&x) {
        trim(format!("{v:.*}", (16 - x) as usize))
    } else {
        format!("{}e{}{:02}", trim(mantissa.to_owned()), if x < 0 { '-' } else { '+' }, x.abs())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn precise_is_printf_17g() {
        for (v, s) in [
            (0.5, "0.5"),
            (0.1, "0.10000000000000001"),
            (1e-5, "1.0000000000000001e-05"),
            (123456.0, "123456"),
            (1e17, "1e+17"),
            (-2.5, "-2.5"),
            (0.0001, "0.0001"),
        ] {
            assert_eq!(super::precise(v), s);
        }
    }
    #[test]
    fn preset_uris_decode() {
        assert_eq!(super::preset_from("clap-preset:1:a%3Ab#k%25").ok().map(|p| (p.0, p.1, p.2)), Some((1, "a:b".into(), "k%".into())));
        assert!(super::preset_from("clap-preset:2:a#b").is_err());
        assert!(super::preset_from("clap-preset:1:a%3#b").is_err());
    }
}
