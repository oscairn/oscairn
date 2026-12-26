// SPDX-License-Identifier: AGPL-3.0-or-later
//! The LV2 host's audio path (`core/lv2-host/Host.cpp:202-216, 719-743`): control queue and apply,
//! parameter setting, and the process loop. Nothing here allocates or locks.

use crate::clap::*;
use crate::events::append;
use crate::host::{Block, Host, Timed};
use crate::lilv::{instance_connect_port, instance_run};
use crate::patch::Packet;
use crate::ports::{Kind, Port};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

struct GateGuard(*const AtomicBool);
impl Drop for GateGuard {
    fn drop(&mut self) {
        unsafe {
            crate::tsan::release(&*self.0);
            (&*self.0).store(false, Ordering::Release);
        }
    }
}

fn silence(outputs: *mut *mut f32, no: u32, frames: u32) {
    if outputs.is_null() {
        return;
    }
    for c in 0..no as usize {
        let out = unsafe { *outputs.add(c) };
        if !out.is_null() {
            unsafe { std::slice::from_raw_parts_mut(out, frames as usize).fill(0.0) };
        }
    }
}

impl Host {
    /// `Lv2Host::queue` (`Host.cpp:202-208`).
    pub(crate) fn queue(&self, event: &Event) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        if head.wrapping_sub(self.tail.load(Ordering::Acquire)) == MAX_EVENTS {
            return false;
        }
        crate::tsan::acquire(&self.tail);
        // SAFETY: the control thread's slot until head's store below gives it to the reader.
        unsafe { *self.commands[head % MAX_EVENTS].get() = *event };
        crate::tsan::release(&self.head);
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    /// `Lv2Host::apply` (`Host.cpp:209-217`), by the gate's holder.
    pub(crate) fn apply(&self, ports: &mut [Port], event: &Event) {
        let e: clap_event_param_value_t = event.get();
        let (minimum, maximum, flags, toggle) = match self.parameter(e.param_id) {
            None => {
                self.drops.fetch_add(1, Ordering::Relaxed);
                return;
            }
            Some(p) => (p.minimum, p.maximum, p.flags, self.toggles[p.id as usize]),
        };
        if flags & CLAP_PARAM_IS_READONLY != 0
            || !e.value.is_finite()
            || e.note_id != -1
            || e.port_index != -1
            || e.channel != -1
            || e.key != -1
        {
            self.drops.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut value = if e.value < minimum { minimum } else if e.value > maximum { maximum } else { e.value };
        if toggle {
            value = if value > 0.0 { 1.0 } else { 0.0 };
        } else if flags & CLAP_PARAM_IS_STEPPED != 0 {
            let truncated = value.trunc();
            value = if truncated < minimum { minimum } else if truncated > maximum { maximum } else { truncated };
        }
        let id = e.param_id as usize;
        ports[id].control = value as f32;
        self.values[id].store(value.to_bits(), Ordering::Relaxed);
    }

    /// `Lv2Host::setParameter` (`Host.cpp:686-698`).
    pub fn set_parameter(&self, id: clap_id, value: f64) -> bool {
        if !self.writable(id) || !value.is_finite() {
            return false;
        }
        let (minimum, maximum, flags, toggle) = {
            let p = match self.parameter(id) {
                Some(p) => p,
                None => return false,
            };
            (p.minimum, p.maximum, p.flags, self.toggles[p.id as usize])
        };
        let mut value = if value < minimum { minimum } else if value > maximum { maximum } else { value };
        if toggle {
            value = if value > 0.0 { 1.0 } else { 0.0 };
        } else if flags & CLAP_PARAM_IS_STEPPED != 0 {
            let truncated = value.trunc();
            value = if truncated < minimum { minimum } else if truncated > maximum { maximum } else { truncated };
        }
        let e = clap_event_param_value_t {
            header: clap_event_header_t {
                size: std::mem::size_of::<clap_event_param_value_t>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: id,
            _pad: 0,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            _pad2: [0; 6],
            value,
        };
        let event = Event::from(&e);
        self.queue(&event)
    }

    fn release_outputs(&self, block: &mut Block) {
        if self.note_outputs != 0 && (block.emitted_count as usize) < block.emitted.len() {
            let at = block.emitted_count as usize;
            block.emitted[at] = Event::note(false, -1, 0.0, 0, -1, -1, -1);
            block.emitted_count += 1;
        }
    }

    /// `Lv2Host::process` (`Host.cpp:719-742`).
    ///
    /// # Safety
    /// Only one thread at a time calls this, with nothing of the last `output_events` still in use.
    /// `inputs` (if `ni > 0`), `outputs` (if `no > 0`), `events` (if `count > 0`), and `t` (if
    /// non-null) must point to valid memory for `frames` samples / `count` events.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn process(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *mut *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        t: *const clap_event_transport_t,
    ) -> bool {
        // SAFETY: the one audio thread's own cell, by this function's contract.
        let block = unsafe { &mut *self.block.get() };
        block.emitted_count = 0;
        block.output_panic = false;
        if frames == 0 {
            return true;
        }
        if frames > self.max_frames || (no != 0 && outputs.is_null()) || (count != 0 && events.is_null()) || count as usize > MAX_PROCESS_EVENTS {
            silence(outputs, no, frames);
            self.errors.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        if self.state_busy.load(Ordering::SeqCst) || self.gate.swap(true, Ordering::Acquire) {
            silence(outputs, no, frames);
            self.release_outputs(block);
            self.resume_panic.store(true, Ordering::SeqCst);
            self.state_silences.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        crate::tsan::acquire(&self.gate);
        let _guard = GateGuard(&self.gate as *const AtomicBool);
        // SAFETY: the gate's holder has the ports; the control thread takes them only in Quiescent, which holds it too.
        let ports = unsafe { &mut *self.ports.get() };
        if self.faulted.load(Ordering::SeqCst) {
            silence(outputs, no, frames);
            self.release_outputs(block);
            self.errors.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        if self.resume_panic.swap(false, Ordering::SeqCst) {
            block.input_panic = true;
            self.release_outputs(block);
        }
        let began = Instant::now();
        let mut total = 0usize;
        let mut tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        crate::tsan::acquire(&self.head);
        while tail != head && total < MAX_BLOCK_EVENTS {
            // SAFETY: head was read with Acquire, so the slot is written, and it is not written again until tail moves past it.
            let event = unsafe { *self.commands[tail % MAX_EVENTS].get() };
            block.ordered[total] = Timed { event, order: total as u32 };
            total += 1;
            tail = tail.wrapping_add(1);
        }
        let event_slice: &[Event] = if count == 0 { &[] } else { unsafe { std::slice::from_raw_parts(events, count as usize) } };
        for event in event_slice {
            if self.valid(event, frames) {
                block.ordered[total] = Timed { event: *event, order: total as u32 };
                total += 1;
            } else {
                let space = event.header().space_id;
                if space != BEAT_SPACE && space != HARMONY_SPACE {
                    self.drops.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        block.ordered[..total].sort_unstable_by(|a, b| {
            let at = a.event.header().time;
            let bt = b.event.header().time;
            if at != bt { at.cmp(&bt) } else { a.order.cmp(&b.order) }
        });
        for p in ports.iter_mut() {
            if p.kind == Kind::Audio {
                let copy = p.input && !inputs.is_null() && p.channel < ni && unsafe { !(*inputs.add(p.channel as usize)).is_null() };
                if copy {
                    let source = unsafe { std::slice::from_raw_parts(*inputs.add(p.channel as usize), frames as usize) };
                    p.audio[..frames as usize].copy_from_slice(source);
                } else {
                    p.audio[..frames as usize].fill(0.0);
                }
            }
        }
        let release_inputs = block.input_panic;
        block.input_panic = false;
        let instance = self.instance;
        let mut next = 0usize;
        let mut start = 0u32;
        while start < frames {
            for i in next..total {
                let e = block.ordered[i].event;
                if e.header().time != start {
                    break;
                }
                if e.header().type_ == CLAP_EVENT_PARAM_VALUE {
                    self.apply(ports, &e);
                }
            }
            let mut end = frames;
            for i in next..total {
                let e = block.ordered[i].event;
                if e.header().type_ == CLAP_EVENT_PARAM_VALUE && e.header().time > start {
                    end = e.header().time;
                    break;
                }
            }
            for (i, p) in ports.iter_mut().enumerate() {
                if p.kind == Kind::Audio {
                    let ptr = unsafe { p.audio.as_mut_ptr().add(start as usize) }.cast();
                    unsafe { instance_connect_port(instance, i as u32, ptr) };
                }
            }
            for p in ports.iter_mut().filter(|p| p.kind == Kind::Atom) {
                let seq = p.sequence();
                let seq_size = if p.input { 8 } else { p.atom_bytes() - 8 };
                let seq_type = if p.input { self.sequence } else { self.chunk };
                unsafe {
                    (*seq).atom.size = seq_size;
                    (*seq).atom.type_ = seq_type;
                    (*seq).body = crate::lilv::LV2_Atom_Sequence_Body { unit: 0, pad: 0 };
                }
                if p.input && p.time {
                    self.transport(p, block, t, start);
                }
            }
            if start == 0 && release_inputs {
                for c in 0..16i32 {
                    self.send_midi(ports, block, -1, 0, (0xb0 | c) as u8, 120, 0);
                    self.send_midi(ports, block, -1, 0, (0xb0 | c) as u8, 123, 0);
                }
            }
            if start == 0 && self.patch.is_some() && self.patch_input != u32::MAX {
                let pending = self.patch.as_ref().map_or(0, |p| p.pending());
                for _ in 0..pending {
                    let mut packet = Packet::default();
                    if !self.patch.as_ref().is_some_and(|p| p.pop(&mut packet)) {
                        break;
                    }
                    let atom_size = u32::from_ne_bytes(packet.bytes[0..4].try_into().unwrap());
                    let atom_type = u32::from_ne_bytes(packet.bytes[4..8].try_into().unwrap());
                    let index = self.patch_input as usize;
                    let midi = self.midi;
                    let data = &packet.bytes[8..8 + atom_size as usize];
                    let outcome = append(&mut ports[index], midi, 0, atom_type, data, atom_size);
                    self.note_append(block, outcome);
                }
            }
            while next < total {
                let e = block.ordered[next].event;
                if e.header().time >= end {
                    break;
                }
                next += 1;
                let type_ = e.header().type_;
                if type_ != CLAP_EVENT_PARAM_VALUE && type_ != CLAP_EVENT_PARAM_GESTURE_BEGIN && type_ != CLAP_EVENT_PARAM_GESTURE_END {
                    self.musical(ports, block, &e, start);
                }
            }
            unsafe { instance_run(instance, end - start) };
            self.worker.emitResponses();
            self.worker.endRun();
            for p in ports.iter().filter(|p| p.kind == Kind::Atom && !p.input) {
                self.collect(p, block, start, end - start);
            }
            start = end;
        }
        // Only now that the sets taken are in `values`: a save takes one from the queue until then (saved_value).
        crate::tsan::release(&self.tail);
        self.tail.store(tail, Ordering::Release);
        silence(outputs, no, frames);
        let mut nonfinite = false;
        for p in ports.iter() {
            if p.kind == Kind::Audio && !p.input && p.audio[..frames as usize].iter().any(|sample| !sample.is_finite()) {
                nonfinite = true;
                break;
            }
        }
        if nonfinite {
            self.faulted.store(true, Ordering::SeqCst);
            self.errors.fetch_add(1, Ordering::Relaxed);
            block.emitted_count = 0;
            self.release_outputs(block);
            return false;
        }
        for p in ports.iter() {
            if p.kind == Kind::Audio && !p.input && p.channel < no && unsafe { !(*outputs.add(p.channel as usize)).is_null() } {
                let out = unsafe { std::slice::from_raw_parts_mut(*outputs.add(p.channel as usize), frames as usize) };
                out.copy_from_slice(&p.audio[..frames as usize]);
            }
        }
        for i in 0..self.parameters.len() {
            let id = self.parameters[i].id as usize;
            if self.parameters[i].flags & CLAP_PARAM_IS_READONLY != 0 {
                let value = ports[id].control;
                if value.is_finite() {
                    self.values[id].store((value as f64).to_bits(), Ordering::SeqCst);
                } else {
                    self.errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if block.output_panic {
            let index = if (block.emitted_count as usize) < block.emitted.len() {
                let at = block.emitted_count as usize;
                block.emitted_count += 1;
                at
            } else {
                block.emitted_count as usize - 1
            };
            block.emitted[index] = Event::note(false, -1, 0.0, frames - 1, -1, -1, -1);
        }
        for i in 1..block.emitted_count as usize {
            let e = block.emitted[i];
            let mut j = i;
            while j > 0 && block.emitted[j - 1].header().time > e.header().time {
                block.emitted[j] = block.emitted[j - 1];
                j -= 1;
            }
            block.emitted[j] = e;
        }
        let us = began.elapsed().as_secs_f64() * 1e6;
        Self::store_f64(&self.last_us, us);
        if us > Self::f64_atomic(&self.max_us) {
            Self::store_f64(&self.max_us, us);
        }
        let total_us = Self::f64_atomic(&self.total_us) + us;
        Self::store_f64(&self.total_us, total_us);
        if self.mode == ProcessingMode::Realtime && us > frames as f64 / self.rate * 1e6 {
            self.deadlines.fetch_add(1, Ordering::Relaxed);
        }
        self.blocks.fetch_add(1, Ordering::Relaxed);
        true
    }
}
