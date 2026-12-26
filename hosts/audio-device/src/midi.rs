// SPDX-License-Identifier: AGPL-3.0-or-later
//! MIDI ports on midir (CoreMIDI on macOS, the ALSA sequencer on Linux): listed by identifier and name, opened as a
//! receiving callback or a sending connection. A Linux kernel without the sequencer (the FANTOM-0's) lists none: the
//! engine reads raw MIDI devices itself there.

use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;
use std::time::Duration;


/// An open input; dropping it closes the port, once a message being received is done.
pub struct Input(#[allow(dead_code)] MidiInputConnection<()>);

/// An open output.
pub struct Output(MidiOutputConnection);

impl Output {
    /// False: the system refused the message.
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        self.0.send(bytes).is_ok()
    }
}

/// Every port of a direction as (identifier, name).
pub fn ports(input: bool) -> Vec<(String, String)> {
    // Without the sequencer there are none, and ALSA prints an error at each try, every second for `generation` (issue 902).
    if cfg!(target_os = "linux") && !std::path::Path::new("/dev/snd/seq").exists() {
        return Vec::new();
    }
    if input {
        let Ok(midi) = MidiInput::new("oscairn") else { return Vec::new() };
        midi.ports().iter().filter_map(|p| Some((p.id(), midi.port_name(p).ok()?))).collect()
    } else {
        let Ok(midi) = MidiOutput::new("oscairn") else { return Vec::new() };
        midi.ports().iter().filter_map(|p| Some((p.id(), midi.port_name(p).ok()?))).collect()
    }
}

/// `receive` gets each message, on the system's MIDI thread, with its time in microseconds since some start.
pub fn open_input(identifier: &str, mut receive: impl FnMut(u64, &[u8]) + Send + 'static) -> Result<Input, String> {
    let mut midi = MidiInput::new("oscairn").map_err(|e| e.to_string())?;
    midi.ignore(Ignore::None); // the clock and transport messages are the engine's to use
    let port = midi.find_port_by_id(identifier).ok_or("no such MIDI input")?;
    midi.connect(&port, "oscairn input", move |micros, bytes, _| receive(micros, bytes), ()).map(Input).map_err(|e| e.to_string())
}

pub fn open_output(identifier: &str) -> Result<Output, String> {
    let midi = MidiOutput::new("oscairn").map_err(|e| e.to_string())?;
    let port = midi.find_port_by_id(identifier).ok_or("no such MIDI output")?;
    midi.connect(&port, "oscairn output").map(Output).map_err(|e| e.to_string())
}

/// Whether a port this program opened is still connected to it. A device pulled out and put back within a second is listed as it
/// was, its connection gone with the old one.
// shortcut: another program that calls itself oscairn counts as this one; ask for the client's process once the alsa crate can.
#[cfg(target_os = "linux")]
pub fn connected(identifier: &str, input: bool) -> bool {
    use alsa::seq::{Addr, PortSubscribeIter, QuerySubsType, Seq};
    let (Ok(address), Ok(seq)) = (identifier.parse::<Addr>(), Seq::open(None, None, true)) else { return true };
    let ours = |client| seq.get_any_client_info(client).is_ok_and(|info| info.get_name().is_ok_and(|name| name == "oscairn"));
    let mut connections = PortSubscribeIter::new(&seq, address, if input { QuerySubsType::READ } else { QuerySubsType::WRITE });
    connections.any(|c| ours(if input { c.get_dest().client } else { c.get_sender().client }))
}
/// CoreMIDI and Windows do not tell.
#[cfg(not(target_os = "linux"))]
pub fn connected(_identifier: &str, _input: bool) -> bool {
    true
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Changes whenever the ports come or go, or a connection to one does: looked at once a second from a thread of the library's own, which starts with the first ask.
pub fn generation() -> u64 {
    static POLL: OnceLock<()> = OnceLock::new();
    POLL.get_or_init(|| {
        let _ = std::thread::Builder::new().name("oscairn midi ports".into()).stack_size(512 << 10).spawn(|| {
            let connections = |input| ports(input).into_iter().map(move |(identifier, name)| (connected(&identifier, input), identifier, name)).collect::<Vec<_>>();
            let signature = || (connections(true), connections(false));
            let mut last = signature();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = signature();
                if now != last {
                    last = now;
                    GENERATION.fetch_add(1, Relaxed);
                }
            }
        });
    });
    GENERATION.load(Relaxed)
}
