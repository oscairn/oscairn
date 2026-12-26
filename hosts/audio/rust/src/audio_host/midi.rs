// SPDX-License-Identifier: AGPL-3.0-or-later
//! `AudioEngine`'s MIDI ports: every input open into the callback and the controllers, every output fed by a thread that
//! sends each message when it is due. A Linux kernel without the ALSA sequencer has its inputs read as raw MIDI.

use super::callback::{unpack, Shared};
use super::devices::{Backend, MidiInput, MidiOutput};
use crate::controller_surfaces::SurfaceInput;
use crate::null_backend::MidiPortInfo;
#[cfg(target_os = "linux")]
use crate::raw_midi::{alsa_sequencer, open_raw_midi, raw_midi_ports, RawMidiReader};
use oscairn_control::session::{ControllerMidi, EndpointKind, MidiEndpoint};
use oscairn_engine_core::process::steady_ns;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// `note_zone.h`'s `maxSources`: ports are numbered from 1 to one below it.
const MAX_SOURCES: u8 = 64;

/// A port open.
struct Open<T> {
    info: MidiPortInfo,
    source: u8, // its number
    port: T,
}
/// The ports open, put in the order of `ports`.
fn listed<T>(open: &mut [Open<T>], ports: &[MidiPortInfo]) -> Vec<MidiEndpoint> {
    open.sort_by_key(|port| ports.iter().position(|info| *info == port.info));
    open.iter().map(|port| endpoint(port.source, port.info.name.clone())).collect()
}

type Outputs = Arc<Mutex<Vec<Open<MidiOutput>>>>;
fn lock(outputs: &Outputs) -> MutexGuard<'_, Vec<Open<MidiOutput>>> {
    outputs.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where an input's messages go, on its thread.
#[derive(Clone)]
struct Incoming {
    shared: Arc<Shared>,
    controllers: ControllerMidi,
    surfaces: SurfaceInput,
}
impl Incoming {
    fn take(&self, source: u8, bytes: &[u8]) {
        self.shared.incoming(&self.controllers, &self.surfaces, source, bytes);
    }
}

pub(super) struct Midi {
    incoming: Incoming,
    keyboard: Vec<(MidiPortInfo, u8)>, // the device's own keys, always open, after the ports in every list
    /// The number of each input open, and each output's name, in the order last returned.
    pub sources: Vec<u8>,
    pub output_names: Vec<String>,
    #[cfg(target_os = "linux")]
    raw: Option<Raw>,
    inputs: Vec<Open<MidiInput>>,
    input_numbers: BTreeMap<String, u8>, // by identifier: a device keeps its number while the engine runs
    output_numbers: BTreeMap<String, u8>,
    outputs: Outputs,
    stopping: Arc<AtomicBool>,
    sender: Option<JoinHandle<()>>,
}

/// The inputs read as ALSA raw MIDI.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct Raw {
    watcher: Option<RawMidiReader>, // of no device: which there are
    changed: Arc<AtomicBool>,       // devices came or went
}

/// The number of the port `identifier`: the one it has, else the lowest free. With every one given, that of a port not
/// among `present`, if those may be given again: a new device plays rather than wait for one that may never return, which
/// then gets another number when it does. A port that is there keeps its own.
fn number(numbers: &mut BTreeMap<String, u8>, identifier: &str, present: Option<&[MidiPortInfo]>) -> Option<u8> {
    if let Some(&known) = numbers.get(identifier) {
        return Some(known);
    }
    let free = (1..MAX_SOURCES).find(|n| !numbers.values().any(|used| used == n)).or_else(|| {
        let absent = numbers.keys().find(|id| present.is_some_and(|present| !present.iter().any(|p| p.identifier == **id))).cloned()?;
        numbers.remove(&absent)
    })?;
    numbers.insert(identifier.to_owned(), free);
    Some(free)
}

/// Every desktop port is reported as USB, as the C++ engine does.
fn endpoint(source: u8, name: String) -> MidiEndpoint {
    MidiEndpoint { kind: EndpointKind::Usb, source, name, port: 0 }
}

impl Midi {
    /// `keyboard`: the device's own keys. `system`: the inputs are the system's, not a test's.
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    pub fn new(shared: Arc<Shared>, controllers: ControllerMidi, surfaces: SurfaceInput, keyboard: Vec<MidiPortInfo>, system: bool) -> Result<Self, String> {
        let (outputs, stopping) = (Outputs::default(), Arc::<AtomicBool>::default());
        let sender = {
            let (shared, outputs, stopping) = (shared.clone(), outputs.clone(), stopping.clone());
            std::thread::Builder::new().name("oscairn-midi-out".into()).stack_size(512 << 10).spawn(move || send(&shared, &outputs, &stopping))
        }
        .map_err(|e| format!("the MIDI output thread did not start: {e}"))?;
        let (mut input_numbers, output_numbers) = Default::default();
        let keyboard = keyboard.into_iter().filter_map(|port| number(&mut input_numbers, &port.identifier, None).map(|source| (port, source))).collect();
        Ok(Midi {
            incoming: Incoming { shared, controllers, surfaces },
            keyboard,
            sources: Vec::new(),
            output_names: Vec::new(),
            // Decided once: a kernel either has the sequencer or not. Where it has, its ports are the raw devices', so never both.
            #[cfg(target_os = "linux")]
            raw: (system && !alsa_sequencer()).then(|| {
                eprintln!("oscairn: no ALSA sequencer; MIDI inputs are read as ALSA raw MIDI");
                Raw::default()
            }),
            inputs: Vec::new(),
            input_numbers,
            output_numbers,
            outputs,
            stopping,
            sender: Some(sender),
        })
    }

    /// What the keyboard's reader plays, by the message's place among the keyboard's inputs.
    pub fn keyboard(&self) -> impl FnMut(usize, &[u8]) + Send + 'static {
        let (incoming, sources) = (self.incoming.clone(), self.keyboard.iter().map(|(_, source)| *source).collect::<Vec<_>>());
        move |input, bytes| {
            if let Some(&source) = sources.get(input) {
                incoming.take(source, bytes);
            }
        }
    }

    /// Whether raw MIDI devices came or went since the last call.
    pub fn raw_changed(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.raw.as_ref().is_some_and(|raw| raw.changed.swap(false, Relaxed));
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// The inputs brought to those of `backend` now (none: no port), then the keyboard's. A port that is there and still connected is
    /// not touched, so no message from it is lost. With them, the numbers of the ports that were opened again: a device pulled out
    /// and put back since the last look, which let go of nothing.
    pub fn open_inputs(&mut self, backend: Option<&Backend>) -> (Vec<MidiEndpoint>, Vec<u8>) {
        let mut inputs = std::mem::take(&mut self.inputs);
        #[cfg(target_os = "linux")]
        let raw = self.raw.is_some();
        #[cfg(not(target_os = "linux"))]
        let raw = false;
        let ports = if raw { self.raw_ports() } else { backend.map(|backend| backend.midi_ports(true)).unwrap_or_default() };
        let connected = |input: &Open<MidiInput>| match &input.port {
            #[cfg(target_os = "linux")]
            MidiInput::Raw(_, ended) => !ended.load(Relaxed),
            _ => backend.is_some_and(|backend| backend.midi_connected(&input.info.identifier, true)),
        };
        let gone: Vec<_> = inputs.extract_if(.., |input| !ports.contains(&input.info) || !connected(input)).collect();
        let again = gone.iter().filter(|input| ports.iter().any(|port| port.identifier == input.info.identifier)).map(|input| input.source).collect();
        drop(gone); // each waits for its message in progress
        for port in &ports {
            if inputs.iter().any(|input| input.info == *port) {
                continue;
            }
            let Some(source) = self.input_number(&port.identifier, &ports) else { continue };
            match self.open_input(backend, port, source) {
                Ok(input) => inputs.push(Open { info: port.clone(), source, port: input }),
                Err(e) => eprintln!("oscairn: the MIDI input {} did not open: {e}", port.name),
            }
        }
        let mut endpoints = listed(&mut inputs, &ports);
        eprintln!("oscairn: {} MIDI inputs open{}", endpoints.len(), if raw { " (ALSA raw MIDI)" } else { "" });
        self.inputs = inputs;
        endpoints.extend(self.keyboard.iter().map(|(port, source)| endpoint(*source, port.name.clone())));
        self.sources = endpoints.iter().map(|e| e.source).collect();
        (endpoints, again)
    }

    fn open_input(&self, backend: Option<&Backend>, port: &MidiPortInfo, source: u8) -> Result<MidiInput, String> {
        let incoming = self.incoming.clone();
        #[cfg(target_os = "linux")]
        if let Some(raw) = &self.raw {
            let device = open_raw_midi(&port.identifier).ok_or("another program may have it")?;
            let (ended, changed) = (Arc::<AtomicBool>::default(), raw.changed.clone());
            let end = ended.clone();
            // A thread for each device, which one coming or going leaves alone; which there are is the watcher's.
            let reader = RawMidiReader::new(
                vec![device],
                move |_, bytes| incoming.take(source, bytes),
                Vec::new(),
                Vec::new,
                move || {
                    end.store(true, Relaxed);
                    changed.store(true, Relaxed);
                },
                Duration::from_secs(1),
            );
            return reader.map(|reader| MidiInput::Raw(reader, ended)).map_err(|e| e.to_string());
        }
        backend.ok_or("no MIDI")?.open_midi_input(&port.identifier, Arc::new(move |bytes| incoming.take(source, bytes)))
    }

    /// The raw MIDI inputs there now, and a thread that tells once these are no longer all of them.
    #[cfg(target_os = "linux")]
    fn raw_ports(&mut self) -> Vec<MidiPortInfo> {
        let ports: Vec<_> = raw_midi_ports().into_iter().map(|p| MidiPortInfo { identifier: p.identifier, name: p.name }).collect();
        if let Some(raw) = &mut self.raw {
            let changed = raw.changed.clone();
            raw.watcher = RawMidiReader::new(
                Vec::new(),
                |_, _| {},
                ports.iter().map(|port| port.identifier.clone()).collect(),
                || raw_midi_ports().into_iter().map(|port| port.identifier).collect(),
                move || changed.store(true, Relaxed),
                Duration::from_secs(1),
            )
            .map_err(|e| eprintln!("oscairn: new raw MIDI inputs will not be noticed: {e}"))
            .ok();
        }
        ports
    }
    #[cfg(not(target_os = "linux"))]
    fn raw_ports(&mut self) -> Vec<MidiPortInfo> {
        Vec::new()
    }

    /// The number of an input, `present` those there now; the keyboard's are always there.
    fn input_number(&mut self, identifier: &str, present: &[MidiPortInfo]) -> Option<u8> {
        let present: Vec<_> = present.iter().chain(self.keyboard.iter().map(|(port, _)| port)).cloned().collect();
        number(&mut self.input_numbers, identifier, Some(&present))
    }

    /// The outputs brought to those of `backend` now (none: no port), as the inputs: one still connected plays on meanwhile.
    // shortcut: past 63 outputs ever seen, new ones are not opened until the engine restarts (as the C++).
    pub fn open_outputs(&mut self, backend: Option<&Backend>) -> Vec<MidiEndpoint> {
        let ports = backend.map(|backend| backend.midi_ports(false)).unwrap_or_default();
        // The system is asked, and ports closed and opened, while the sender goes on: it is held up only to change the list.
        let mut kept: Vec<_> = lock(&self.outputs).iter().map(|output| output.info.clone()).collect();
        kept.retain(|info| ports.contains(info) && backend.is_some_and(|backend| backend.midi_connected(&info.identifier, false)));
        let gone: Vec<_> = lock(&self.outputs).extract_if(.., |output| !kept.contains(&output.info)).collect();
        drop(gone);
        let mut opened = Vec::new();
        for (backend, port) in backend.into_iter().flat_map(|backend| ports.iter().filter(|port| !kept.contains(port)).map(move |port| (backend, port))) {
            let Some(source) = number(&mut self.output_numbers, &port.identifier, None) else { continue };
            match backend.open_midi_output(&port.identifier) {
                Ok(output) => opened.push(Open { info: port.clone(), source, port: output }),
                Err(e) => eprintln!("oscairn: the MIDI output {} did not open: {e}", port.name),
            }
        }
        let mut outputs = lock(&self.outputs);
        outputs.append(&mut opened);
        let endpoints = listed(&mut outputs, &ports);
        self.output_names = endpoints.iter().map(|e| e.name.clone()).collect();
        endpoints
    }

    /// A message now, to the output at `index` of those open: a Mackie surface's feedback.
    pub fn send_to(&self, index: usize, bytes: &[u8]) {
        if let Some(output) = lock(&self.outputs).get_mut(index) {
            output.port.send(bytes);
        }
    }
}

impl Drop for Midi {
    fn drop(&mut self) {
        self.inputs.clear();
        self.stopping.store(true, Relaxed);
        if let Some(sender) = self.sender.take() {
            sender.thread().unpark();
            let _ = sender.join(); // it ends; a panic there was said by the panic itself
        }
    }
}

/// `AudioEngine::Sender::run`: what the callback queued, each message to the outputs it names when it is due.
fn send(shared: &Shared, outputs: &Outputs, stopping: &AtomicBool) {
    let mut waiting: Vec<[u64; 3]> = Vec::new();
    while !stopping.load(Relaxed) {
        shared.outgoing.drain(|message| waiting.push(message));
        let any = {
            let mut outputs = lock(outputs);
            waiting.sort_by_key(|&[due, ..]| due); // stable: messages due together keep their order
            let now = steady_ns() as u64;
            let due = waiting.partition_point(|&[due, ..]| due <= now);
            for [_, ports, message] in waiting.drain(..due) {
                let (bytes, size, _) = unpack(message);
                outputs.iter_mut().filter(|output| ports >> output.source & 1 == 1).for_each(|output| output.port.send(&bytes[..size]));
            }
            if outputs.is_empty() {
                waiting.clear();
            }
            !outputs.is_empty()
        };
        // Well inside the audio's latency, after which every message is due; with no output open what comes goes nowhere.
        std::thread::park_timeout(Duration::from_millis(if any { 1 } else { 100 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_keep_their_numbers_and_an_absent_inputs_is_given_again() {
        let mut numbers = BTreeMap::new();
        for n in 1..MAX_SOURCES {
            assert_eq!(number(&mut numbers, &format!("port {n}"), None), Some(n));
        }
        assert_eq!(number(&mut numbers, "port 7", None), Some(7), "known");
        assert_eq!(number(&mut numbers, "new", None), None, "an output's is never given again");
        // The new port is listed first, before ports that have their numbers and are there: theirs are not taken.
        let named = |name: String| MidiPortInfo { identifier: name.clone(), name };
        let mut present = vec![named("new".into())];
        present.extend((1..MAX_SOURCES).filter(|&n| n != 9).map(|n| named(format!("port {n}"))));
        assert_eq!(number(&mut numbers, "new", Some(&present)), Some(9), "port 9 alone is not there");
        assert_eq!(numbers.get("port 9"), None);
        for n in (1..MAX_SOURCES).filter(|&n| n != 9) {
            assert_eq!(number(&mut numbers, &format!("port {n}"), Some(&present)), Some(n), "still its own");
        }
        assert_eq!(number(&mut numbers, "port 9", Some(&present)), None, "back, with every number in use");
        present.retain(|p| p.identifier != "port 5");
        assert_eq!(number(&mut numbers, "port 9", Some(&present)), Some(5), "back, once another has gone");
    }
}
