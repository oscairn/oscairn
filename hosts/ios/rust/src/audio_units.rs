// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Swift shell's Audio Units (hosts/ios/Sources/AUv3Host.swift), through `oscairn_ios.h`.
use oscairn_control::auv3::{stereo_frames, AudioUnit, AudioUnits, Component, Listed};
use std::ffi::c_void;
use std::ptr::NonNull;

/// AudioToolbox's AudioBuffer.
#[repr(C)]
struct AudioBuffer {
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}
/// An AudioBufferList of two buffers: a stereo block, one channel each.
#[repr(C)]
struct Stereo {
    count: u32,
    buffers: [AudioBuffer; 2],
}

extern "C" {
    fn oscairn_ios_au_list(out: *mut Listed, capacity: u32) -> u32;
    fn oscairn_ios_au_open(component: *const Listed, sample_rate: f64, frames: u32) -> *mut c_void;
    fn oscairn_ios_au_render(unit: *mut c_void, frames: u32, input: *const Stereo, output: *mut Stereo, sample_time: f64) -> i32;
    fn oscairn_ios_au_close(unit: *mut c_void);
    fn oscairn_ios_au_set_clap_state(unit: *mut c_void, data: *const u8, size: u64) -> bool;
    fn oscairn_ios_au_clap_state(unit: *mut c_void, out: *mut u8, capacity: u64) -> i64;
}

/// The device's Audio Units.
pub struct System;
/// One opened by the Swift shell, for blocks of up to `frames`.
pub struct Unit {
    handle: NonNull<c_void>,
    frames: u32,
}
// SAFETY: opened off the audio thread and handed to it; the Swift object has no thread affinity of its own.
unsafe impl Send for Unit {}

fn stereo(left: *const f32, right: *const f32, frames: u32) -> Stereo {
    let buffer = |data: *const f32| AudioBuffer { channels: 1, bytes: frames.saturating_mul(4), data: data.cast_mut().cast() };
    Stereo { count: 2, buffers: [buffer(left), buffer(right)] }
}

impl AudioUnits for System {
    type Unit = Unit;
    fn list(&self, out: &mut [Listed]) -> usize {
        let capacity = u32::try_from(out.len()).unwrap_or(u32::MAX);
        // SAFETY: `out` holds `capacity` of oscairn_ios_au_component, which Listed matches; Swift writes at most that.
        unsafe { oscairn_ios_au_list(out.as_mut_ptr(), capacity) as usize }
    }
    fn open(&self, component: Component, sample_rate: f64, frames: u32) -> Option<Unit> {
        if !sample_rate.is_finite() || sample_rate <= 0.0 || frames == 0 || frames > u32::MAX / 4 {
            return None;
        }
        let code = u32::from_be_bytes;
        let listed = Listed { kind: code(component.kind), subtype: code(component.subtype), manufacturer: code(component.manufacturer), version: 0 };
        // SAFETY: a valid component for the call; the handle returned is ours until closed.
        NonNull::new(unsafe { oscairn_ios_au_open(&listed, sample_rate, frames) }).map(|handle| Unit { handle, frames })
    }
}

impl AudioUnit for Unit {
    fn render(&mut self, input: Option<[&[f32]; 2]>, output: [&mut [f32]; 2], sample_time: f64) -> Result<(), i32> {
        const PARAM_ERR: i32 = -50; // kAudio_ParamError
        let frames = stereo_frames(input, &output, self.frames).ok_or(PARAM_ERR)?;
        let input = input.map(|[l, r]| stereo(l.as_ptr(), r.as_ptr(), frames));
        let [left, right] = output;
        let mut output = stereo(left.as_mut_ptr(), right.as_mut_ptr(), frames);
        let input = input.as_ref().map_or(std::ptr::null(), |i| i as *const Stereo);
        // SAFETY: an open handle; every buffer holds `frames` samples (stereo_frames), within the frames it was opened for,
        // and outlives the call.
        let status = unsafe { oscairn_ios_au_render(self.handle.as_ptr(), frames, input, &mut output, sample_time) };
        if status == 0 {
            let n = frames as usize;
            for (buf, dst) in output.buffers.iter().zip([left, right]) {
                if buf.data != dst.as_mut_ptr().cast() {
                    let copied = if buf.data.is_null() {
                        0
                    } else {
                        let count = n.min((buf.bytes / 4) as usize);
                        // SAFETY: Apple's AURenderBlock contract allows the AU to redirect mData to its own buffer of at least mDataByteSize bytes.
                        let src = unsafe { std::slice::from_raw_parts(buf.data.cast::<f32>(), count) };
                        dst[..count].copy_from_slice(src);
                        count
                    };
                    dst[copied..n].fill(0.0);
                }
            }
            Ok(())
        } else {
            Err(status)
        }
    }
    fn set_clap_state(&mut self, state: &[u8]) -> bool {
        // SAFETY: an open handle; `state` is read for the call only.
        unsafe { oscairn_ios_au_set_clap_state(self.handle.as_ptr(), state.as_ptr(), state.len() as u64) }
    }
    fn clap_state(&mut self, out: &mut [u8]) -> Option<u64> {
        // SAFETY: an open handle; Swift writes into `out` only when the whole state fits in its length.
        u64::try_from(unsafe { oscairn_ios_au_clap_state(self.handle.as_ptr(), out.as_mut_ptr(), out.len() as u64) }).ok()
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        // SAFETY: opened by oscairn_ios_au_open, closed once.
        unsafe { oscairn_ios_au_close(self.handle.as_ptr()) };
    }
}
