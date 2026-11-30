// SPDX-License-Identifier: AGPL-3.0-or-later
//! MIDI ports on midir (CoreMIDI on macOS, the ALSA sequencer on Linux): listed by identifier and name, opened as a
//! receiving callback or a sending connection. A Linux kernel without the sequencer (the FANTOM-0's) lists none: the
//! engine reads raw MIDI devices itself there.

use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub type Receive = unsafe extern "C" fn(user: *mut c_void, bytes: *const u8, size: u32, micros: u64);

struct Callback {
    receive: Receive,
    user: *mut c_void,
}

// SAFETY: the engine's callback is made to be called from the device's thread, and its state outlives the port.
unsafe impl Send for Callback {}

impl Callback {
    fn call(&self, micros: u64, bytes: &[u8]) {
        // SAFETY: as above; `bytes` is the message, valid for the call.
        unsafe { (self.receive)(self.user, bytes.as_ptr(), bytes.len() as u32, micros) }
    }
}

pub enum Port {
    #[allow(dead_code)] // held: dropping it closes the port
    Input(MidiInputConnection<()>),
    Output(Mutex<MidiOutputConnection>),
}

/// Every port of a direction as (identifier, name).
pub fn ports(input: bool) -> Vec<(String, String)> {
    if input {
        let Ok(midi) = MidiInput::new("oscairn") else { return Vec::new() };
        midi.ports().iter().filter_map(|p| Some((p.id(), midi.port_name(p).ok()?))).collect()
    } else {
        let Ok(midi) = MidiOutput::new("oscairn") else { return Vec::new() };
        midi.ports().iter().filter_map(|p| Some((p.id(), midi.port_name(p).ok()?))).collect()
    }
}

pub fn open(input: bool, identifier: &str, receive: Receive, user: *mut c_void) -> Result<Port, String> {
    if input {
        let mut midi = MidiInput::new("oscairn").map_err(|e| e.to_string())?;
        midi.ignore(Ignore::None); // the clock and transport messages are the engine's to use
        let port = midi.find_port_by_id(identifier).ok_or("no such MIDI input")?;
        let callback = Callback { receive, user };
        midi.connect(&port, "oscairn input", move |micros, bytes, _| callback.call(micros, bytes), ()).map(Port::Input).map_err(|e| e.to_string())
    } else {
        let midi = MidiOutput::new("oscairn").map_err(|e| e.to_string())?;
        let port = midi.find_port_by_id(identifier).ok_or("no such MIDI output")?;
        midi.connect(&port, "oscairn output").map(|c| Port::Output(Mutex::new(c))).map_err(|e| e.to_string())
    }
}

pub fn send(port: &Port, bytes: &[u8]) -> bool {
    match port {
        Port::Output(connection) => connection.lock().is_ok_and(|mut c| c.send(bytes).is_ok()),
        Port::Input(_) => false,
    }
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Changes whenever the ports come or go: looked at once a second from a thread of the library's own, which starts with the first ask.
pub fn generation() -> u64 {
    static POLL: OnceLock<()> = OnceLock::new();
    POLL.get_or_init(|| {
        let _ = std::thread::Builder::new().name("oscairn midi ports".into()).spawn(|| {
            let signature = || (ports(true), ports(false));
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
