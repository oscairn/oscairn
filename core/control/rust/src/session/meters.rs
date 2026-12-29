// SPDX-License-Identifier: AGPL-3.0-or-later
//! `Session::meter`, `partMeters` and `wireMeters` (core/control/src/parts.cpp:1248-1433).

use super::{channels_of, pairs, Session, Wire, WireKind, WireOwner, GRAPH_INPUT, GRAPH_OUTPUT};
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

#[derive(Default)]
pub struct MeterShared {
    pub meters: Mutex<BTreeMap<u32, Vec<f64>>>,
    pub wire_meters: Mutex<BTreeMap<u32, Vec<f64>>>,
    pub master: Mutex<Vec<f64>>,
}
pub struct PartMeter {
    pub part: u32,
    pub peak: f64,
    pub channels: Vec<f64>,
    pub stolen: u64,
    pub hard_chokes: u64,
}

pub struct WireMeter {
    pub wire: u32,
    pub peak: f64,
    pub channels: Vec<f64>,
}

pub struct MasterMeter {
    pub peak: f64,
    pub channels: Vec<f64>,
}

/// The C++ max_element peak: empty is zero, and comparisons keep the first value on ties and NaN.
fn meter_peak(channels: &[f64]) -> f64 {
    let Some((&first, rest)) = channels.split_first() else { return 0.0 };
    rest.iter().fold(first, |largest, &value| if largest < value { value } else { largest })
}

impl Session {
    /// Session::meter (parts.cpp:1254-1301): take each source's peaks once, then hold this tick's meters.
    /// Session::service is the control thread, not the audio thread; like the C++ meter, this tick may allocate.
    // The 0.99 hold is the C++ tick decay, and 16 is Graph::meterChannels (graph.h).
    pub(super) fn meter(&mut self) {
        // std::max returns its first argument unless the second is greater, including for NaN and signed zero.
        let max = |a: f64, b: f64| if a < b { b } else { a };
        let mut peaks: BTreeMap<u32, [f32; 16]> = BTreeMap::new();
        for w in &self.wires {
            if w.kind == WireKind::Audio && !peaks.contains_key(&w.from) {
                peaks.insert(w.from, self.graph.take_peaks(w.from));
            }
        }
        let mut wires: BTreeMap<u32, Vec<f64>> = BTreeMap::new();
        let mut parts: BTreeMap<u32, Vec<f64>> = BTreeMap::new();
        for w in &self.wires {
            if w.kind != WireKind::Audio {
                continue;
            }
            let Some(channels) = channels_of(&self.graph, w.from, w.from_port, false) else { continue };
            let mut bars: Vec<f64> = vec![0.0; channels.min(16) as usize];
            let mut offset = 0u32;
            if w.from != GRAPH_INPUT && w.from != GRAPH_OUTPUT {
                if let Some(n) = self.graph.node(w.from) {
                    n.host.ports(false, |ports| {
                        for p in ports {
                            if p.id == w.from_port { break; }
                            offset += p.channels;
                        }
                    });
                }
            }
            let source = peaks.get(&w.from).copied().unwrap_or([0.0; 16]);
            // A fader a lane moves counts as it plays, not as the part has it: the wire's, and those of the empty buses on its way.
            let send = (w.part, w.send);
            let live_send = w.live && w.send != 0 && self.live_send(w.part, w.send);
            let lane = |f: &u32| self.lane_faders.contains(&(*f, 0)) && self.live_fader(*f);
            let sent = live_send && self.lane_faders.contains(&send);
            let playing = |slot: Option<&u8>| slot.map_or(1.0, |&s| f64::from(self.graph.live_gain_playing(s)));
            // (level, mute) with its first `n` faders, whose rest is `fixed` (`unsent` without its send).
            let live = |n: usize, was: (f64, bool), fixed: f64, unsent: f64, fixed_mute: bool| {
                let faders = w.faders.get(..n).unwrap_or(&w.faders);
                if !w.live || !(sent || faders.iter().any(lane)) {
                    return was;
                }
                let level = if live_send { unsent * playing(self.send_slots.get(&send)) } else { fixed };
                (level * faders.iter().map(|f| playing(self.fader_slots.get(f))).product::<f64>(), fixed_mute)
            };
            let (level, mute) = live(w.faders.len(), (w.level, w.mute), w.fixed, w.unsent, w.fixed_mute);
            // A pan a lane's morph moves: how far it plays from the part's own.
            let shift = match (self.pan_slots.get(&w.part), self.find_part(w.part)) {
                (Some([l, r]), Ok(p)) if w.fader && w.send == 0 && self.live_pan(w.part) => playing(Some(r)) - playing(Some(l)) - p.pan,
                _ => 0.0,
            };
            let panned = |pan: f64| if shift.abs() > 1e-6 { (pan + shift).clamp(-1.0, 1.0) } else { pan };
            if !mute {
                if let Some(compiled) = pairs(&self.graph, &Wire { pan: panned(w.pan), ..w.clone() }, level) {
                    for (from, _, gain) in compiled {
                        let channel = offset + from;
                        if let (Some(bar), Some(&peak)) = (bars.get_mut(from as usize), source.get(channel as usize)) {
                            *bar = max(*bar, f64::from(peak) * gain);
                        }
                    }
                }
            }
            if w.fader && w.owner == WireOwner::Part && w.via.is_empty() {
                let part = parts.entry(w.part).or_default();
                if part.len() < bars.len() { part.resize(bars.len(), 0.0); }
                for (slot, value) in part.iter_mut().zip(&bars) { *slot = max(*slot, *value); }
            }
            if w.owner == WireOwner::Part && w.enabled {
                for v in &w.via {
                    let bus = parts.entry(v.bus).or_default();
                    if bus.len() < bars.len() { bus.resize(bars.len(), 0.0); }
                    let (level, mute) = live(v.faders, (v.level, v.mute), v.fixed, v.unsent, v.fixed_mute);
                    if mute { continue; }
                    let mut at = w.clone();
                    at.pan = panned(v.pan);
                    if let Some(compiled) = pairs(&self.graph, &at, level) {
                        for (from, _, gain) in compiled {
                            let channel = offset + from;
                            if let (Some(bar), Some(&peak)) = (bus.get_mut(from as usize), source.get(channel as usize)) {
                                *bar = max(*bar, f64::from(peak) * gain);
                            }
                        }
                    }
                }
            }
            wires.insert(w.id, bars);
        }
        for p in &self.parts { parts.entry(p.id).or_default(); }
        let mut meters = self.shared.meter_state.meters.lock().unwrap_or_else(PoisonError::into_inner);
        let mut wire_meters = self.shared.meter_state.wire_meters.lock().unwrap_or_else(PoisonError::into_inner);
        for (id, bars) in &mut parts {
            if let Some(old) = meters.get(id) {
                for (bar, was) in bars.iter_mut().zip(old) { *bar = max(*bar, was * 0.99); }
            }
        }
        for (id, bars) in &mut wires {
            if let Some(old) = wire_meters.get(id) {
                for (bar, was) in bars.iter_mut().zip(old) { *bar = max(*bar, was * 0.99); }
            }
        }
        *meters = parts;
        *wire_meters = wires;
        let raw = self.graph.take_output_peaks();
        let n = self.graph.output_channels().min(16) as usize;
        let mut master_channels: Vec<f64> = raw.iter().take(n).map(|&p| f64::from(p)).collect();
        let mut master_lock = self.shared.meter_state.master.lock().unwrap_or_else(PoisonError::into_inner);
        for (bar, was) in master_channels.iter_mut().zip(master_lock.iter()) {
            *bar = max(*bar, was * 0.99);
        }
        *master_lock = master_channels;
    }

    /// Session::partMeters: the held part peaks, with the note costs of all the part's plugins.
    pub fn part_meters(&self) -> Vec<PartMeter> {
        let mut out = Vec::new();
        let meters = self.shared.meter_state.meters.lock().unwrap_or_else(PoisonError::into_inner);
        for (&part, channels) in meters.iter() {
            let peak = meter_peak(channels);
            let (mut stolen, mut hard_chokes) = (0, 0);
            if let Ok(p) = self.find_part(part) {
                if let Ok(nodes) = self.nodes_of(p.id) {
                    for node in nodes {
                        let cost = self.graph.note_cost(node).unwrap_or_default();
                        stolen += cost.stolen + cost.stolen_for_device;
                        hard_chokes += cost.hard_chokes;
                    }
                }
            }
            out.push(PartMeter { part, peak, channels: channels.clone(), stolen, hard_chokes });
        }
        out
    }

    /// Session::wireMeters: the held audio-wire peaks.
    pub fn wire_meters(&self) -> Vec<WireMeter> {
        let meters = self.shared.meter_state.wire_meters.lock().unwrap_or_else(PoisonError::into_inner);
        meters.iter().map(|(&wire, channels)| WireMeter { wire, peak: meter_peak(channels), channels: channels.clone() }).collect()
    }

    /// The master output's held peaks, if any output channels are configured.
    pub fn master_meter(&self) -> Option<MasterMeter> {
        let channels = self.shared.meter_state.master.lock().unwrap_or_else(PoisonError::into_inner);
        if channels.is_empty() { return None; }
        Some(MasterMeter { peak: meter_peak(&channels), channels: channels.clone() })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn master_meter_reports_channels_peak_and_decays() {
        let mut session = Session::new(48000.0, 128).unwrap();
        // No output peaks yet: master_meter is None.
        assert!(session.master_meter().is_none());
        // Populate the shared state as if a meter tick had run with signal.
        *session.shared.meter_state.master.lock().unwrap() = vec![0.5, 0.3];
        let m = session.master_meter().unwrap();
        assert_eq!(m.channels, vec![0.5, 0.3]);
        assert_eq!(m.peak, 0.5);
        // A meter tick with no new graph peaks decays the held values (0.99×).
        session.meter();
        let m = session.master_meter().unwrap();
        assert_eq!(m.channels.len(), 2);
        let (l, r) = (m.channels.first().copied().unwrap(), m.channels.get(1).copied().unwrap());
        assert!((l - 0.495).abs() < 1e-9, "decayed: {l}");
        assert!((r - 0.297).abs() < 1e-9, "decayed: {r}");
        // Cleared shared state: None again.
        *session.shared.meter_state.master.lock().unwrap() = vec![];
        assert!(session.master_meter().is_none());
    }
}
