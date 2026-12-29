// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the benches that run plugins share: the clocks, the engine audio thread's scheduling, blocks paced as a device's
//! callback, and the worker processes running plugins.

use crate::graph::{Connection, Graph, GraphAudio, Zone, GRAPH_OUTPUT};
pub use super::{make_realtime, steady_ns, thread_cpu_ns};
use crate::worker::sys;
pub(crate) use crate::worker_host::plugin_processes;
use crate::Event;
use std::ffi::c_int;
use std::time::{Duration, Instant};

pub const RATE: f64 = 48000.0;
pub const FRAMES: u32 = 128;
/// realtime.h's mixingReserve: the part of a callback no worker is waited for in.
const MIXING_RESERVE: f64 = 0.15;

/// This process's CPU time, every thread's, in nanoseconds.
pub fn process_cpu_ns() -> i64 {
    sys::clock(if cfg!(target_vendor = "apple") { 12 } else { 2 }) // CLOCK_PROCESS_CPUTIME_ID
}
pub fn period(rate: f64, frames: u32) -> Duration {
    Duration::from_secs_f64(f64::from(frames) / rate)
}
/// The value at fraction `p` of the sorted values; 0 for none.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted.get((p * sorted.len().saturating_sub(1) as f64) as usize).copied().unwrap_or(0.0)
}
pub fn sorted(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(f64::total_cmp);
    values
}

/// Blocks at the device's rate, from now.
pub struct Pace {
    next: Instant,
    period: Duration,
}
impl Pace {
    pub fn new(period: Duration) -> Pace {
        Pace { next: Instant::now(), period }
    }
    /// Sleeps until the block after the one before is due (std::this_thread::sleep_until).
    pub fn wait(&mut self) {
        self.next += self.period;
        std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
    }
}

/// The zone of part `part` + 1: every note of MIDI channel `part`.
pub fn channel_zone(part: u32, priority: u8) -> Zone {
    let mut zone = Zone::new([0, 127], [0.0, 1.0], 1 << (part % 16), 0, 1.0, 0.0);
    (zone.part, zone.priority) = (part + 1, priority);
    zone
}
/// Graph::connectAudio(from, to) for stereo nodes: `from`'s main output into `to`'s main input, or the graph's output.
pub fn connect(graph: &mut Graph, from: u32, to: u32, gain: f64) -> Result<(), String> {
    let port = |node: u32, input: bool| {
        if node == GRAPH_OUTPUT {
            return Ok(0);
        }
        graph.node(node).and_then(|n| n.host.main_ports(input).ok()?.first().copied()).ok_or_else(|| format!("node {node} has no main audio port"))
    };
    let route = Connection { from: (from, port(from, false)?, 0), to: (to, port(to, true)?, 0), channels: 2, gain, live: [0; 4] };
    graph.connect_audio(&route).map_err(|e| e.0.to_owned())
}

/// A block on the graph under the callback's deadline, `inputs` silent or the layout's; its wall and thread CPU microseconds.
pub fn block(audio: &mut GraphAudio, inputs: &[*const f32], out: &mut [Vec<f32>; 2], events: &[Event]) -> (f64, f64) {
    let outputs = out.each_mut().map(|c| c.as_mut_ptr());
    let (start, cpu) = (steady_ns(), thread_cpu_ns());
    audio.set_callback_deadline(start + (period(RATE, FRAMES).as_nanos() as f64 * (1.0 - MIXING_RESERVE)) as i64);
    audio.begin_block();
    audio.process_with_listener(inputs, &outputs, FRAMES, None, events, None, None, None);
    audio.clear_midi_out();
    audio.set_callback_deadline(0);
    let cpu = thread_cpu_ns() - cpu;
    ((steady_ns() - start) as f64 / 1e3, cpu as f64 / 1e3)
}

/// The blocks these nodes' workers played late or silenced.
pub fn missed(graph: &Graph, nodes: impl IntoIterator<Item = u32>) -> u64 {
    nodes.into_iter().filter_map(|n| graph.node(n)).map(|n| n.host.worker_statistics()).map(|s| s.lateBlocks + s.silentBlocks).sum()
}

/// residentBytes: a process's resident memory, file pages included; 0 when it cannot be read.
pub fn resident_bytes(pid: c_int) -> u64 {
    #[cfg(target_vendor = "apple")]
    {
        extern "C" {
            fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut [u64; 12], size: c_int) -> c_int;
        }
        let mut info = [0u64; 12]; // proc_taskinfo, 96 bytes: pti_virtual_size, then pti_resident_size
        // SAFETY: PROC_PIDTASKINFO (4) into a buffer of its size.
        let n = unsafe { proc_pidinfo(pid, 4, 0, &mut info, 96) };
        if n == 96 { info[1] } else { 0 }
    }
    #[cfg(target_os = "linux")]
    {
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).unwrap_or_default();
        statm.split_whitespace().nth(1).and_then(|pages| pages.parse::<u64>().ok()).unwrap_or(0) * sys::page_size() as u64
    }
}
