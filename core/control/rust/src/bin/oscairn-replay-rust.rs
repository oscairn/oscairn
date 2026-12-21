// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-replay-rust (RFC 0049 step 4): the Rust control layer driven in process from a
//! transcript's requests and host lines, as core/control/tests/replay.cpp drives the C++ one; what
//! it answers is recorded through OSCAIRN_TRANSCRIPT, which replay.py sets and then compares.
//!   oscairn-replay-rust [--socket] [--fixture KEY=PATH]... TRANSCRIPT|-
//! With "-" the lines come from stdin and each answer also goes to stdout, one line per line that
//! has one. Unknown host lines stop the replay with an error.
//! With --socket each client is a connection of its own to a LocalServer in this process, as
//! replay.cpp's --socket (which says what a socket cannot carry and how replay.py compares it).

use oscairn_control::local_transport::{self, Stream};
use oscairn_control::rpc::MAX_MESSAGE_BYTES;
use oscairn_control::session::{ControlGroup, ControlInput, ControlInputKind, EndpointKind, MidiClockEvent, MidiEndpoint, SessionAudio, GROUP_ROLES};
use oscairn_engine_core::Event;
use oscairn_control::{transcript::mark, JsonRpc, LocalServer, Session};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// A path inside a JSON string.
fn escaped(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A path as `std::filesystem::path::generic_string` writes it.
fn generic(path: &Path) -> String {
    let s = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        s.replace('\\', "/")
    } else {
        s
    }
}

fn sound_id(file: &Path, id: &str) -> Result<(), String> {
    let types = oscairn_control::files::item_types::built_in();
    let mut info = oscairn_control::files::info::read_info_file(file, "oscairn.sound", &types)?;
    info.id = id.to_owned();
    oscairn_control::files::info::write_info(file, &info)?;
    info.hash = oscairn_control::files::info::content_hash_file(file)?;
    oscairn_control::files::info::write_info(file, &info)
}

fn build_at(data: &Path, format: &str, id: &str, version: &str) -> Result<PathBuf, String> {
    let folder = data
        .join("Plugins")
        .join(format)
        .join(oscairn_package::rules::plugin_folder_name(id, version))
        .join(oscairn_package::rules::platform());
    for entry in std::fs::read_dir(folder).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_file() && path.extension().is_some_and(|e| e == "clap") {
            return Ok(path);
        }
    }
    Err("no plugin build in the version store".into())
}

fn claim(session: &mut Session, data: &Path, format: &str, id: &str, from: &str, to: &str) -> Result<(), String> {
    let key_file = data.join("Keys/replay.key");
    if !key_file.exists() {
        if let Some(folder) = key_file.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        let contents = b"oscairn-key-1\n4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb\n"; // files_vectors.cpp's test seed
        if oscairn_control::files::signing::write_private_file(&key_file, contents).is_none() {
            return Err("cannot make the replay key".into());
        }
    }
    let key = oscairn_control::files::signing::load_key(&key_file)?;
    for version in [from, to] {
        let build = build_at(data, format, id, version)?;
        let message = oscairn_package::signing::build_message(
            format,
            id,
            version,
            &oscairn_package::rules::platform(),
            &oscairn_package::write::bundle_digest(&build).map_err(|e| e.to_string())?,
        );
        let signature = key.sign(&message);
        let signature_file = PathBuf::from(format!("{}.sig", build.to_string_lossy()));
        oscairn_control::files::signing::write_signatures(&signature_file, &[signature])?;
    }
    let manifest = data
        .join("Plugins")
        .join(format)
        .join(oscairn_package::rules::plugin_folder_name(id, to))
        .join("plugin.json");
    let text = format!(
        "{{\"format\":\"{format}\",\"id\":\"{id}\",\"version\":\"{to}\",\"name\":\"Replay\",\"opensStateFrom\":\"{from}\",\"claimKey\":\"{}\"}}\n",
        key.public_key()
    );
    std::fs::write(manifest, text).map_err(|e| e.to_string())?;
    session
        .set_trusted_key(oscairn_control::session::TrustedKey {
            id: String::new(),
            key: key.public_key(),
            name: "Replay".into(),
            scope: vec!["plugins".into()],
            revoked: false,
        })
        .map_err(|e| format!("{e:?}"))?;
    Ok(())
}

struct AsyncState {
    pending: Vec<Vec<u8>>,
    replies: Vec<String>,
    count: usize,
    stream: Option<Stream>,
    error: Option<String>,
}

struct AsyncRun {
    client: u32,
    state: Arc<Mutex<AsyncState>>,
    ready: Arc<Condvar>,
    sent: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    poll_generation: Arc<AtomicU64>,
    session: Arc<Mutex<Session>>,
    server: Arc<Mutex<LocalServer>>,
    client_thread: Option<JoinHandle<()>>,
    grace: bool,
}

fn async_lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn response_line(line: &str) -> bool {
    line.starts_with("{\"jsonrpc\":\"2.0\",\"id\":")
}

/// A client in --socket mode: its connection (none once the server closed it), or an app's, restricted, in process.
enum Connection {
    Socket(Option<Stream>),
    Local(Box<JsonRpc>),
}

/// --socket: the server, its private folder and endpoint, and the clients' connections.
struct Sockets {
    server: LocalServer,
    path: PathBuf,
    clients: BTreeMap<u32, Connection>,
}

impl Sockets {
    /// Sends one line on `stream` and polls the server until it was answered, or, with no answer, until nothing more
    /// comes: one client at a time, so the server records the clients' lines in the transcript's order.
    fn exchange(server: &mut LocalServer, session: &mut Session, stream: &mut Stream, line: &[u8]) -> Result<Vec<String>, String> {
        stream.queue(line).map_err(|e| e.to_string())?;
        let (mut replies, mut idle) = (Vec::new(), 0);
        while idle < 3 && !stream.eof {
            let mut got = false;
            let mut step = || -> std::io::Result<()> {
                stream.flush()?;
                server.poll(session, 0);
                while stream.read(MAX_MESSAGE_BYTES * 64)? {
                    got = true;
                }
                Ok(())
            };
            if step().is_err() {
                stream.eof = true; // the server closed it under the line
            }
            while let Some(reply) = stream.line() {
                replies.push(String::from_utf8_lossy(&reply).into_owned());
            }
            idle = if got || !stream.output.is_empty() { 0 } else { idle + 1 };
        }
        Ok(replies)
    }
}

#[derive(Default)]
struct Replay {
    fixtures: BTreeMap<String, String>, // KEY: its path, written "<KEY>" in the transcript
    session: Option<Session>,
    audio: Option<SessionAudio>,
    clients: BTreeMap<u32, JsonRpc>,
    sockets: Option<Sockets>,
    live: bool,
    manual: bool, // concurrent replay records client lines itself
    async_run: Option<AsyncRun>,
    repeat: Option<(u32, Vec<Vec<u8>>)>, // "! repeat N" until "! end"
    app_clients: std::collections::BTreeSet<u32>,
    inputs: Vec<MidiEndpoint>, // the host's MIDI inputs, as "! input" lines gave them
    panel: Vec<ControlGroup>,  // the host profile's groups, as "! panel" lines gave them
    outputs: Vec<MidiEndpoint>, // the host's MIDI outputs, as "! output" lines gave them
    input_channels: u32,        // the session's audio inputs ("! session RATE FRAMES INPUTS")
    events: Vec<(Event, u8)>,   // "! event" lines', for the next render's first block
    clocks: Vec<MidiClockEvent>, // "! clock" lines', likewise
}

/// "HEX": 1 to 3 bytes in lowercase hex.
fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    (hex.len().is_multiple_of(2) && (2..=6).contains(&hex.len()) && hex.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| (0..hex.len() / 2).filter_map(|i| hex.get(i * 2..i * 2 + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect())
}

impl Replay {
    fn record(&self, client: u32, tag: u8, text: &[u8]) {
        if self.manual {
            oscairn_control::transcript::record_manual(client, tag, text);
        }
    }
    fn answer(&self, line: &str) {
        if self.live {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }
    fn expand(&self, line: &[u8], json: bool) -> Vec<u8> {
        let mut line = line.to_vec();
        for (key, path) in &self.fixtures {
            let (from, to) = (format!("<{key}>").into_bytes(), if json { escaped(path) } else { path.clone() }.into_bytes());
            while let Some(at) = line.windows(from.len()).position(|w| w == from.as_slice()) {
                line.splice(at..at + from.len(), to.iter().copied());
            }
        }
        line
    }
    /// `<KEY>` as a saved file on Windows holds a fixture's path: backslashed inside a JSON string, extended (`\\?\`) or not.
    #[cfg(windows)]
    fn windows_written(&self, word: &str, extended: bool) -> String {
        let mut word = word.to_owned();
        for (key, path) in &self.fixtures {
            let native = format!("{}{path}", if extended { r"\\?\" } else { "" }).replace('/', "\\");
            word = word.replace(&format!("<{key}>"), &escaped(&native));
        }
        word
    }
    /// The session and client `n`, made at its first line.
    fn client(&mut self, n: u32) -> Result<(&mut Session, &mut JsonRpc), String> {
        let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
        Ok((session, self.clients.entry(n).or_default()))
    }
    /// `blocks` blocks of `length` frames, each between two control ticks: whether all were silent, and an FNV-1a hash
    /// of their samples' bits, left then right, block by block.
    fn render(&mut self, blocks: u32, length: u32) -> Result<(), String> {
        let (Some(session), Some(audio)) = (self.session.as_mut(), self.audio.as_mut()) else { return Err("no '! session' line before this one".into()) };
        if length == 0 || length > session.frames {
            return Err("render: frames beyond the session's block".into());
        }
        let (mut left, mut right) = (vec![0f32; length as usize], vec![0f32; length as usize]);
        let mut hash: u64 = 1_469_598_103_934_665_603; // as the C++ driver starts it (FNV-1a's basis, its last digit left out)
        let mut silent = true;
        // The audio inputs, as replay.cpp's: each channel a ramp, (frame + 7 * channel) % 64 / 64 - 0.5, over the whole render.
        let mut inputs = vec![vec![0f32; length as usize]; self.input_channels as usize];
        let (events, sources): (Vec<Event>, Vec<u8>) = std::mem::take(&mut self.events).into_iter().unzip();
        let clocks = std::mem::take(&mut self.clocks);
        let mut midi = Vec::new();
        for block in 0..blocks {
            for (c, channel) in inputs.iter_mut().enumerate() {
                for (i, x) in channel.iter_mut().enumerate() {
                    *x = ((block as usize * length as usize + i + 7 * c) % 64) as f32 / 64.0 - 0.5;
                }
            }
            let ins: Vec<*const f32> = inputs.iter().map(|c| c.as_ptr()).collect();
            session.service()?;
            let first = block == 0;
            let (e, c, t) = if first { (&events[..], &clocks[..], &sources[..]) } else { (&[][..], &[][..], &[][..]) };
            if !audio.process_with(&ins, &[left.as_mut_ptr(), right.as_mut_ptr()], length, e, c, t) {
                return Err("render failed".into());
            }
            for m in audio.midi_output() {
                let bytes: String = m.bytes.iter().take(m.size as usize).map(|b| format!("{b:02x}")).collect();
                midi.push(format!(r#""{block}/{} {} {bytes}""#, m.time, m.ports));
            }
            session.service()?;
            for x in left.iter().chain(&right) {
                silent = silent && x.abs() <= 1e-6;
                for b in x.to_bits().to_le_bytes() {
                    hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
        let midi = if midi.is_empty() { String::new() } else { format!(r#","midi":[{}]"#, midi.join(",")) };
        let reply = format!(r#"{{"silent":{silent},"hash":"{hash:016x}"{midi}}}"#);
        mark(format!("< {reply}").as_bytes());
        self.answer(&reply);
        Ok(())
    }
    fn line(&mut self, text: &[u8]) -> Result<(), String> {
        if let Some((_, body)) = self.repeat.as_mut() {
            if text.starts_with(b"! repeat") {
                return Err("a repeat inside a repeat".into());
            }
            if text != b"! end" {
                body.push(text.to_vec());
                return Ok(());
            }
            let Some((times, body)) = self.repeat.take() else { return Ok(()) };
            for _ in 0..times {
                for line in &body {
                    self.line(line)?;
                }
            }
            return Ok(());
        }
        if text.is_empty() || text.first() == Some(&b'#') {
            mark(text);
            return Ok(());
        }
        let at = text.iter().take_while(|c| c.is_ascii_digit()).count();
        let n = if at > 0 { std::str::from_utf8(text.get(..at).unwrap_or_default()).ok().and_then(|d| d.parse().ok()).ok_or("bad client number")? } else { 1 };
        let tag = *text.get(at).ok_or("no tag")?;
        let rest = text.get(at + 2..).unwrap_or_default();
        match tag {
            b'<' => return Ok(()), // what was answered then; replay.py compares
            b'>' if self.async_run.as_ref().is_some_and(|run| run.client == n) => {
                let message = self.expand(rest, true);
                self.queue_async(n, &message)?;
                return Ok(());
            }
            b'>' if self.sockets.is_some() => {
                let message = self.expand(rest, true);
                for reply in self.over_socket(n, &message)? {
                    self.answer(&reply);
                }
                return Ok(());
            }
            b'>' => {
                let message = self.expand(rest, true);
                self.record(n, b'>', &message);
                let (session, client) = self.client(n)?;
                let reply = client.dispatch(session, &message);
                self.record(n, b'<', reply.as_deref().unwrap_or_default().as_bytes());
                self.answer(reply.as_deref().unwrap_or_default());
                return Ok(());
            }
            b'!' => {}
            _ => return Err("unknown tag".into()),
        }
        let rest = String::from_utf8_lossy(rest).into_owned();
        let mut words = rest.split_whitespace();
        match words.next().unwrap_or_default() {
            "manual" => {
                if self.manual {
                    return Err("manual recording already enabled".into());
                }
                self.manual = true;
                std::env::set_var("OSCAIRN_REPLAY_MANUAL", "1");
                mark(text);
            }
            "poll" if self.socket_client(n) => {} // the server polls each connection at its own ticks; replay.py leaves these out
            "async" => {
                let count = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                if count == 0 {
                    return Err("async COUNT, COUNT at least 1".into());
                }
                mark(text);
                self.start_async(n, count)?;
            }
            "wait" => {
                mark(text);
                self.finish_async(n)?;
            }
            "socket" => {
                self.ensure_socket()?;
                self.clients.remove(&n);
                if let Some(sockets) = self.sockets.as_mut() {
                    sockets.clients.remove(&n);
                }
                mark(text);
            }
            "restrict" if self.sockets.is_some() => {
                let bits = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                let app_client = self.app_clients.contains(&n);
                let sockets = self.sockets.as_mut().ok_or("no sockets")?;
                match sockets.clients.entry(n) {
                    std::collections::btree_map::Entry::Occupied(_) if !app_client => {
                        return Err("over a socket, restrict is a client's first line".into());
                    }
                    std::collections::btree_map::Entry::Occupied(_) => {}
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        let mut rpc = JsonRpc::new();
                        rpc.restrict(bits);
                        slot.insert(Connection::Local(Box::new(rpc)));
                    }
                }
            }
            "poll" if self.sockets.is_some() => {
                let now = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                let Some(Connection::Local(client)) = self.sockets.as_mut().and_then(|s| s.clients.get_mut(&n)) else { return Err("no such client".into()) };
                let list = client.notifications(session, now);
                self.answer(&format!("[{}]", list.join(",")));
            }
            "poll" => {
                let now = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                let (session, client) = self.client(n)?;
                let list = client.notifications(session, now);
                self.answer(&format!("[{}]", list.join(",")));
            }
            "restrict" => {
                let bits = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                self.client(n)?.1.restrict(bits);
            }
            "app" => {
                let host = words.next().and_then(|w| w.parse().ok()).ok_or("app HOST CLIENT")?;
                let client = words.next().and_then(|w| w.parse().ok()).ok_or("app HOST CLIENT")?;
                self.app(host, client)?;
                mark(text);
            }
            "fixture" => {
                let key = words.next().unwrap_or_default();
                if key == "data" {
                    return Ok(()); // this run's own, marked at the start
                }
                let path = self.fixtures.get(key).ok_or_else(|| format!("no --fixture {key}=PATH given"))?;
                mark(format!("! fixture {key} {path}").as_bytes());
            }
            "session" => {
                let rate: f64 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0.0);
                let frames: u32 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                // INPUTS: an audio input port of that many channels, sent from the graph input (none: no inputs).
                let inputs: u32 = match words.next() {
                    Some(w) => w.parse().ok().filter(|&n| (1..=8).contains(&n)).ok_or("session RATE FRAMES [INPUTS], INPUTS 1 to 8")?,
                    None => 0,
                };
                if self.session.is_some() || rate <= 0.0 || frames == 0 {
                    return Err("one session, with a rate and a block size".into());
                }
                use oscairn_engine_core::graph::Port;
                let layout = if inputs > 0 { vec![Port { id: 0, channels: inputs }] } else { Vec::new() };
                let mut session = Session::with_layout(rate, frames, layout, vec![Port { id: 0, channels: 2 }])?;
                self.input_channels = inputs;
                self.audio = session.take_audio();
                self.session = Some(session);
                mark(text);
                if let Some(sockets) = &mut self.sockets {
                    sockets.server.listen(&sockets.path).map_err(|e| e.to_string())?;
                }
            }
            "startup" => {
                // As an engine starts: a node played from the notes in, into the output, committed, the undo history cleared.
                let line = String::from_utf8_lossy(&self.expand(text.get(2..).unwrap_or_default(), false)).into_owned();
                let (name, path) = line.get(8..).and_then(|rest| rest.split_once(' ')).ok_or("startup NAME PATH")?;
                let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                let node = session.add(name, path, "")?;
                session.connect_notes(oscairn_control::session::GRAPH_INPUT, node)?;
                session.connect_audio(node, oscairn_control::session::GRAPH_OUTPUT)?;
                session.commit()?;
                session.clear_history();
                mark(format!("! {line}").as_bytes());
            }
            "render" => {
                let blocks: u32 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                let length: u32 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                mark(text);
                self.render(blocks, length)?;
            }
            "input" => {
                // A MIDI input the host has (a USB one), its name to the end of the line (replay.cpp's input).
                let source: u8 = words.next().and_then(|w| w.parse().ok()).filter(|s| (1..=63).contains(s)).ok_or("input SOURCE NAME, SOURCE 1 to 63")?;
                let name = rest.split_once(' ').and_then(|(_, r)| r.trim_start().split_once(' ')).map_or("", |(_, n)| n.trim_start());
                if name.is_empty() {
                    return Err("input SOURCE NAME, SOURCE 1 to 63".into());
                }
                self.inputs.retain(|e| e.source != source);
                self.inputs.push(MidiEndpoint { kind: EndpointKind::Usb, source, name: name.to_owned(), port: 0 });
                let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                session.set_midi_inputs(self.inputs.clone());
                mark(text);
            }
            "output" => {
                // A MIDI output the host has (a USB one), numbered SOURCE, its name to the end of the line (replay.cpp's output).
                let number: u8 = words.next().and_then(|w| w.parse().ok()).filter(|s| (1..=63).contains(s)).ok_or("output NUMBER NAME, NUMBER 1 to 63")?;
                let name = rest.split_once(' ').and_then(|(_, r)| r.trim_start().split_once(' ')).map_or("", |(_, n)| n.trim_start());
                if name.is_empty() {
                    return Err("output NUMBER NAME, NUMBER 1 to 63".into());
                }
                self.outputs.retain(|e| e.source != number);
                self.outputs.push(MidiEndpoint { kind: EndpointKind::Usb, source: number, name: name.to_owned(), port: 0 });
                let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                session.set_midi_outputs(self.outputs.clone());
                mark(text);
            }
            "event" => {
                // "event SOURCE HEX": a MIDI message from that input (255: untagged) into the graph at the next render's
                // first block, at frame 0, as the audio thread hands the host's MIDI to process (replay.cpp's event).
                let source: Option<u8> = words.next().and_then(|w| w.parse().ok());
                let (Some(source), Some(bytes)) = (source, words.next().and_then(hex_bytes)) else {
                    return Err("event SOURCE HEX, 1 to 3 bytes in lowercase hex".into());
                };
                let at = |i: usize| bytes.get(i).copied().unwrap_or(0);
                self.events.push((Event::midi(at(0), at(1), at(2), 0), source));
                mark(text);
            }
            "clock" => {
                // "clock STATUS SAMPLE POSITION": a MIDI clock message (hex status) at an absolute sample, into the next
                // render's first block (replay.cpp's clock).
                let status = words.next().and_then(|w| u8::from_str_radix(w, 16).ok());
                let sample: Option<i64> = words.next().and_then(|w| w.parse().ok());
                let position: Option<u16> = words.next().and_then(|w| w.parse().ok());
                let (Some(status), Some(sample_time), Some(song_position)) = (status, sample, position) else {
                    return Err("clock STATUS SAMPLE POSITION".into());
                };
                self.clocks.push(MidiClockEvent { status, sample_time, song_position });
                mark(text);
            }
            "midi" => {
                // A message from that input to the controller input, as its MIDI thread hands it over; then taken, as the
                // control thread does when the MIDI thread wakes it (replay.cpp's midi).
                let source: Option<u8> = words.next().and_then(|w| w.parse().ok());
                let hex = words.next().unwrap_or_default();
                let bytes: Option<Vec<u8>> =
                    (hex.len().is_multiple_of(2) && (2..=6).contains(&hex.len()) && hex.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')))
                        .then(|| (0..hex.len() / 2).filter_map(|i| hex.get(i * 2..i * 2 + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect());
                let (Some(source), Some(bytes)) = (source, bytes) else { return Err("midi SOURCE HEX, 1 to 3 bytes in lowercase hex".into()) };
                let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                session.controller_midi_input().push(source, &bytes);
                session.take_controller_midi();
                mark(text);
            }
            "panel" => {
                // A host profile's group of panel controls, added to those before (none: no groups); replay.cpp's panel.
                let fields: Vec<&str> = words.by_ref().collect();
                if fields.is_empty() {
                    self.panel.clear();
                } else {
                    let bad = || "panel KIND COUNT ROLE FUNCTIONS FOLLOWS REST JUMP".to_owned();
                    let [kind, count, role, functions, follows, rest, jump] = fields.as_slice() else { return Err(bad()) };
                    let list = |text: &str| -> Vec<String> {
                        if text == "-" {
                            Vec::new()
                        } else {
                            text.split(',').map(str::to_owned).collect()
                        }
                    };
                    let count: u32 = count.parse().ok().filter(|&c| c != 0).ok_or_else(bad)?;
                    let role = GROUP_ROLES.iter().find(|r| r.0 == *role).map(|r| r.1).ok_or_else(bad)?;
                    let jump = match *jump {
                        "0" => false,
                        "1" => true,
                        _ => return Err(bad()),
                    };
                    let mut rests = Vec::new();
                    for r in list(rest) {
                        rests.push(if r == "x" { f64::NAN } else { r.parse().map_err(|_| bad())? });
                    }
                    self.panel.push(ControlGroup {
                        role,
                        jump,
                        kind: (*kind).to_owned(),
                        count,
                        functions: list(functions),
                        follows: list(follows),
                        rest: rests,
                        ..ControlGroup::default()
                    });
                }
                let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                session.set_host_controllers(self.panel.clone(), Vec::new())?;
                mark(text);
            }
            "control" => {
                // A panel's control by identity, as the host's panel plays it (replay.cpp's control).
                let bad = || "control NAME KIND VALUE, KIND absolute, relative or switch".to_owned();
                let (name, kind, value) = (words.next().ok_or_else(bad)?, words.next().ok_or_else(bad)?, words.next().ok_or_else(bad)?);
                let kind = match kind {
                    "absolute" => ControlInputKind::Absolute,
                    "relative" => ControlInputKind::Relative,
                    "switch" => ControlInputKind::Switch,
                    _ => return Err(bad()),
                };
                let value: f64 = value.parse().map_err(|_| bad())?;
                let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                let played = session.controller_control(name, ControlInput { kind, value });
                mark(text);
                let reply = format!(r#"{{"played":{played}}}"#);
                mark(format!("< {reply}").as_bytes());
                self.answer(&reply);
            }
            "sound-id" => {
                let line = String::from_utf8_lossy(&self.expand(text.get(2..).unwrap_or_default(), false)).into_owned();
                let words: Vec<&str> = line.split_ascii_whitespace().collect();
                if let ["sound-id", file, id] = words[..] {
                    sound_id(Path::new(file), id)?;
                } else {
                    return Err("sound-id FILE ID".into());
                }
                mark(format!("! {line}").as_bytes());
            }
            "plugin-store" => {
                let line = String::from_utf8_lossy(text.get(2..).unwrap_or_default()).into_owned();
                let words: Vec<&str> = line.split_ascii_whitespace().collect();
                if let ["plugin-store", format, id, version, key] = words[..] {
                    let source = self.fixtures.get(key).ok_or_else(|| format!("no --fixture {key}=PATH given"))?;
                    let data = self.fixtures.get("data").ok_or("no data folder")?;
                    let folder = Path::new(data)
                        .join("Plugins")
                        .join(format)
                        .join(oscairn_package::rules::plugin_folder_name(id, version))
                        .join(oscairn_package::rules::platform());
                    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                    let filename = Path::new(source).file_name().ok_or("plugin-store source has no filename")?;
                    std::fs::copy(source, folder.join(filename)).map_err(|e| e.to_string())?;
                } else {
                    return Err("plugin-store FORMAT ID VERSION FIXTURE".into());
                }
                mark(format!("! {line}").as_bytes());
            }
            "claim" => {
                let line = String::from_utf8_lossy(text.get(2..).unwrap_or_default()).into_owned();
                let words: Vec<&str> = line.split_ascii_whitespace().collect();
                if let ["claim", format, id, from, to] = words[..] {
                    let data = self.fixtures.get("data").ok_or("no data folder")?;
                    let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                    claim(session, Path::new(data), format, id, from, to)?;
                } else {
                    return Err("claim FORMAT ID FROM TO".into());
                }
                mark(format!("! {line}").as_bytes());
            }
            "pressure" => {
                let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
                let released = session.memory_pressure();
                mark(text);
                let reply = format!(r#"{{"released":{released}}}"#);
                mark(format!("< {reply}").as_bytes());
                self.answer(&reply);
            }
            "files" => {
                // FOLDER's files (replay.cpp's files): each one's SHA-256, a JSON file's without its info block, and parsed.
                let line = String::from_utf8_lossy(&self.expand(text.get(2..).unwrap_or_default(), false)).into_owned();
                let folder = PathBuf::from(line.get(6..).unwrap_or_default());
                let mut files = Vec::new();
                let mut folders = vec![folder.clone()];
                while let Some(f) = folders.pop() {
                    for e in std::fs::read_dir(&f).map_err(|e| e.to_string())? {
                        let path = e.map_err(|e| e.to_string())?.path();
                        if path.is_dir() {
                            folders.push(path);
                        } else if path.is_file() {
                            files.push(path.strip_prefix(&folder).map_err(|e| e.to_string())?.to_path_buf());
                        }
                    }
                }
                files.sort();
                let mut list = Vec::new();
                for f in files {
                    let mut text = std::fs::read(folder.join(&f)).map_err(|e| e.to_string())?;
                    let json = f.extension().is_some_and(|e| e == "json");
                    let mut hashed = text.clone();
                    if let Some((from, to)) = oscairn_control::session::info_span(&text).filter(|_| json) {
                        hashed.drain(from..to);
                    }
                    while json && text.last() == Some(&b'\n') {
                        text.pop();
                    }
                    let inner = if json { format!(r#","json":{}"#, String::from_utf8_lossy(&text)) } else { String::new() };
                    list.push(format!(r#"{{"path":"{}","sha256":"{}"{inner}}}"#, escaped(&generic(&f)), oscairn_package::sha256(&hashed)));
                }
                mark(format!("! {line}").as_bytes());
                let reply = format!(r#"{{"files":[{}]}}"#, list.join(","));
                mark(format!("< {reply}").as_bytes());
                self.answer(&reply);
            }
            "measurements" => {
                // Write the admission fixture into this run's own data folder (replay.cpp's measurements).
                let json = rest.strip_prefix("measurements").unwrap_or("").trim_start();
                if json.is_empty() || json.len() > 4 * 1024 * 1024 || json.contains('\0') {
                    return Err("measurements JSON".into());
                }
                let data = self.fixtures.get("data").ok_or("no data folder")?;
                std::fs::write(Path::new(data).join("measurements.json"), format!("{json}\n"))
                    .map_err(|e| format!("measurements.json: {e}"))?;
                mark(text);
            }
            "env" | "unenv" => {
                // A variable the control layer reads, set or removed (replay.cpp's env).
                let line = String::from_utf8_lossy(&self.expand(text.get(2..).unwrap_or_default(), false)).into_owned();
                let set = line.starts_with("env ");
                let rest = line.split_once(' ').map_or("", |(_, r)| r);
                let (name, value) = rest.split_once(' ').map_or((rest, None), |(n, v)| (n, Some(v)));
                if name.is_empty() || set != value.is_some() || name.contains('=') || line.contains('\0') {
                    return Err("env NAME VALUE, unenv NAME".into());
                }
                match value {
                    Some(v) => std::env::set_var(name, v),
                    None => std::env::remove_var(name),
                }
                mark(format!("! {line}").as_bytes());
            }
            "touch" => {
                let raw = String::from_utf8_lossy(text.get(2..).unwrap_or_default()).into_owned();
                let fields: Vec<&str> = raw.split_ascii_whitespace().collect();
                let [verb, file] = fields.as_slice() else { return Err("touch FILE".into()) };
                if *verb != "touch" {
                    return Err("touch FILE".into());
                }
                let line = String::from_utf8_lossy(&self.expand(file.as_bytes(), false)).into_owned();
                std::fs::write(&line, b"").map_err(|e| format!("cannot create {line}: {e}"))?;
                mark(format!("! touch {line}").as_bytes());
            }
            "remove-tree" => {
                let raw = String::from_utf8_lossy(text.get(2..).unwrap_or_default()).into_owned();
                let fields: Vec<&str> = raw.split_ascii_whitespace().collect();
                let [verb, file] = fields.as_slice() else { return Err("remove-tree FOLDER".into()) };
                if *verb != "remove-tree" {
                    return Err("remove-tree FOLDER".into());
                }
                let line = String::from_utf8_lossy(&self.expand(file.as_bytes(), false)).into_owned();
                let path = Path::new(&line);
                if path.is_dir() {
                    std::fs::remove_dir_all(path).map_err(|e| format!("cannot remove {line}: {e}"))?;
                } else {
                    std::fs::remove_file(path).map_err(|e| format!("cannot remove {line}: {e}"))?;
                }
                mark(format!("! remove-tree {line}").as_bytes());
            }
            "replace" | "remove" => {
                // A saved file damaged, or gone (replay.cpp's replace and remove).
                let line = String::from_utf8_lossy(&self.expand(text.get(2..).unwrap_or_default(), false)).into_owned();
                // Split before the fixtures' paths go in, so FROM keeps its <KEY>s.
                let raw = String::from_utf8_lossy(text.get(2..).unwrap_or_default()).into_owned();
                let words: Vec<&str> = raw.split_ascii_whitespace().collect();
                let expand = |w: &str| String::from_utf8_lossy(&self.expand(w.as_bytes(), false)).into_owned();
                match words[..] {
                    ["remove", file] => {
                        let file = expand(file);
                        std::fs::remove_file(&file).map_err(|e| format!("no {file} to remove: {e}"))?
                    }
                    ["replace", file, pattern, to] => {
                        let file = expand(file);
                        let was = std::fs::read(&file).map_err(|e| format!("{file}: {e}"))?;
                        #[allow(unused_mut)] // set again only on Windows
                        let mut from = expand(pattern);
                        #[cfg(windows)]
                        for extended in [true, false] {
                            let contains = |s: &str| was.windows(s.len()).any(|w| w == s.as_bytes());
                            if !contains(&from) && contains(&self.windows_written(pattern, extended)) {
                                from = self.windows_written(pattern, extended);
                            }
                        }
                        let to = expand(to);
                        let (from, to) = (from.as_bytes(), to.as_bytes());
                        let (mut now, mut rest, mut found) = (Vec::new(), &was[..], false);
                        while let Some(i) = rest.windows(from.len()).position(|w| w == from) {
                            let (before, after) = rest.split_at(i);
                            now.extend_from_slice(before);
                            now.extend_from_slice(to);
                            rest = after.get(from.len()..).unwrap_or_default();
                            found = true;
                        }
                        now.extend_from_slice(rest);
                        if !found {
                            return Err(format!("no {} in {file}", String::from_utf8_lossy(from)));
                        }
                        std::fs::write(&file, now).map_err(|e| format!("{file}: {e}"))?;
                    }
                    _ => return Err("replace FILE FROM TO, remove FILE".into()),
                }
                mark(format!("! {line}").as_bytes());
            }
            "asset-library" => {
                // A library in the sound asset store's registry, as assets.register leaves one (replay.cpp's).
                // As replay.cpp reads it: two words (`>>`, any run of C-locale white space between), then the rest.
                let line = String::from_utf8_lossy(text.get(2..).unwrap_or_default()).into_owned();
                let space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r');
                let word = |s: &str| -> (String, String) {
                    let s = s.trim_start_matches(space);
                    let end = s.find(space).unwrap_or(s.len());
                    (s.get(..end).unwrap_or_default().to_owned(), s.get(end..).unwrap_or_default().to_owned())
                };
                let (_, rest) = word(&line);
                let (id, rest) = word(&rest);
                let (fingerprint, rest) = word(&rest);
                let name = rest.trim_start_matches(space);
                if id.is_empty() || fingerprint.is_empty() || name.is_empty() {
                    return Err("asset-library ID FINGERPRINT NAME".into());
                }
                let root = std::path::Path::new(self.fixtures.get("data").ok_or("no data folder")?).join("assets");
                std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(root.join("libraries.tsv")).map_err(|e| e.to_string())?;
                std::io::Write::write_all(&mut file, format!("{id}\t{fingerprint}\t\t{name}\n").as_bytes()).map_err(|e| e.to_string())?;
                mark(text);
            }
            "repeat" => {
                let times: u32 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                if times == 0 {
                    return Err("repeat N, N at least 1".into());
                }
                self.repeat = Some((times, Vec::new()));
            }
            _ => return Err("unknown host line (! end without ! repeat?)".into()),
        }
        Ok(())
    }
}

impl Replay {
    fn app(&mut self, host: u32, client: u32) -> Result<(), String> {
        self.ensure_socket()?;
        let sockets = self.sockets.as_mut().ok_or("! app needs a session")?;
        if host == client || sockets.clients.contains_key(&client) {
            return Err("app client already exists".into());
        }
        let fd = {
            let from = sockets.clients.get_mut(&host).ok_or("no such host client")?;
            let Connection::Socket(Some(stream)) = from else { return Err("host is not a socket client".into()) };
            stream.take_descriptor().ok_or("apps.connect did not hand over a descriptor")?
        };
        let stream = Stream::with_descriptors(fd, true).map_err(|e| e.to_string())?;
        sockets.clients.insert(client, Connection::Socket(Some(stream)));
        self.app_clients.insert(client);
        Ok(())
    }

    /// Whether client `n` is (or will be, at its first line) a connection of its own.
    fn socket_client(&self, n: u32) -> bool {
        self.sockets.as_ref().is_some_and(|s| !matches!(s.clients.get(&n), Some(Connection::Local(_))))
    }

    /// A message to client `n` over its connection, made at its first line; what the server answered. A message past
    /// the transport's line limit closes the connection unanswered, as the transport does with any such line.
    fn over_socket(&mut self, n: u32, message: &[u8]) -> Result<Vec<String>, String> {
        self.prepare_async_send(n)?;
        self.record(n, b'>', message);
        if self.async_run.is_some() {
            return self.over_socket_async(n, message);
        }
        let mut empty = false;
        let replies = {
            let session = self.session.as_mut().ok_or("no '! session' line before this one")?;
            let sockets = self.sockets.as_mut().ok_or("no sockets")?;
            let path = sockets.path.clone();
            let connection = match sockets.clients.entry(n) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let socket = local_transport::connect(&path).map_err(|e| format!("connect: {e}"))?;
                    e.insert(Connection::Socket(Some(Stream::with_descriptors(socket, true).map_err(|e| e.to_string())?)))
                }
            };
            match connection {
                Connection::Local(rpc) => {
                    let replies: Vec<String> = rpc.dispatch(session, message).into_iter().collect();
                    empty = replies.is_empty();
                    Ok(replies)
                }
                Connection::Socket(None) => Err(format!("client {n}'s connection was closed by the server")),
                Connection::Socket(Some(stream)) => {
                    let replies = Sockets::exchange(&mut sockets.server, session, stream, message)?;
                    let closed = stream.eof;
                    if closed {
                        *connection = Connection::Socket(None);
                    }
                    match (message.len() > MAX_MESSAGE_BYTES, closed) {
                        (true, false) => Err(format!("the server took a line of {} bytes, past its limit", message.len())),
                        (false, true) => Err(format!("the server closed client {n}'s connection")),
                        _ => Ok(if replies.is_empty() { vec![String::new()] } else { replies }),
                    }
                }
            }
        }?;
        for reply in &replies {
            self.record(n, b'<', reply.as_bytes());
        }
        if empty {
            self.record(n, b'<', b"");
        }
        Ok(replies)
    }
}

fn exchange_async(stream: &mut Stream, line: &[u8]) -> Result<Vec<String>, String> {
    stream.queue(line).map_err(|e| e.to_string())?;
    let wants_reply = String::from_utf8_lossy(line).contains("\"id\"");
    let deadline = Instant::now() + Duration::from_secs(30); // local_socket.cpp's load-call bound
    let (mut replies, mut idle) = (Vec::new(), 0);
    while (if wants_reply { Instant::now() < deadline } else { idle < 3 }) && !stream.eof {
        let mut got = false;
        let step = (|| -> std::io::Result<()> {
            stream.flush()?;
            while stream.read(MAX_MESSAGE_BYTES * 64)? {
                got = true;
            }
            Ok(())
        })();
        if step.is_err() {
            stream.eof = true;
        }
        while let Some(reply) = stream.line() {
            replies.push(String::from_utf8_lossy(&reply).into_owned());
        }
        if wants_reply && replies.iter().any(|line| response_line(line) || line.starts_with('[')) {
            break;
        }
        idle = if got || !stream.output.is_empty() { 0 } else { idle + 1 };
        std::thread::sleep(Duration::from_millis(1));
    }
    if wants_reply && replies.is_empty() && !stream.eof && Instant::now() >= deadline {
        return Err("timed out waiting for the asynchronous server's reply".into());
    }
    if replies.is_empty() {
        replies.push(String::new());
    }
    Ok(replies)
}

impl Replay {
    fn ensure_socket(&mut self) -> Result<(), String> {
        if self.sockets.is_some() {
            return Ok(());
        }
        if self.async_run.is_some() {
            return Err("cannot change the socket during asynchronous replay".into());
        }
        if self.session.is_none() {
            return Err("socket needs a session".into());
        }
        let data = self.fixtures.get("data").ok_or("no data folder")?.clone();
        let folder = Path::new(&data).join("socket");
        local_transport::make_private_directory(&folder).map_err(|e| e.to_string())?;
        let path = folder.join("c.sock");
        let mut server = LocalServer::new();
        server.listen(&path).map_err(|e| e.to_string())?;
        self.sockets = Some(Sockets { server, path, clients: BTreeMap::new() });
        Ok(())
    }

    fn start_async(&mut self, n: u32, count: usize) -> Result<(), String> {
        self.ensure_socket()?;
        if self.async_run.is_some() || count == 0 {
            return Err("async needs one socket session and a positive response count".into());
        }
        let session = self.session.take().ok_or("async needs a session")?;
        let sockets = self.sockets.as_mut().ok_or("async needs --socket")?;
        let path = sockets.path.clone();
        let existing = sockets.clients.contains_key(&n);
        let stream = if existing {
            match sockets.clients.get_mut(&n) {
                Some(Connection::Socket(slot)) => slot.take(),
                _ => None,
            }
        } else {
            None
        };
        let stream = match stream {
            Some(stream) => stream,
            None if !existing => {
                let socket = local_transport::connect(&path).map_err(|e| format!("connect: {e}"))?;
                Stream::with_descriptors(socket, true).map_err(|e| e.to_string())?
            }
            None => return Err("asynchronous client is closed".into()),
        };
        let server = std::mem::replace(&mut sockets.server, LocalServer::new());
        let state = Arc::new(Mutex::new(AsyncState {
            pending: Vec::new(),
            replies: Vec::new(),
            count,
            stream: Some(stream),
            error: None,
        }));
        let ready = Arc::new(Condvar::new());
        let sent = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let poll_generation = Arc::new(AtomicU64::new(0));
        let sent_generation = Arc::new(AtomicU64::new(0));
        let (client_state, client_ready) = (state.clone(), ready.clone());
        let (client_sent, client_done) = (sent.clone(), done.clone());
        let (client_poll, client_sent_generation) = (poll_generation.clone(), sent_generation.clone());
        let client_thread = std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let pending = {
                    let mut state = async_lock(&client_state);
                    while state.pending.len() < count && !client_done.load(Ordering::Acquire) {
                        state = client_ready.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                    if client_done.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    state.pending.clone()
                };
                {
                    let mut state = async_lock(&client_state);
                    let stream = state.stream.as_mut().ok_or("asynchronous client is closed")?;
                    for line in &pending {
                        stream.queue(line).map_err(|e| e.to_string())?;
                    }
                    while !stream.output.is_empty() {
                        stream.flush().map_err(|e| e.to_string())?;
                    }
                }
                client_sent_generation.store(client_poll.load(Ordering::Acquire), Ordering::Release);
                client_sent.store(true, Ordering::Release);
                let mut responses = 0;
                while responses < count && !client_done.load(Ordering::Acquire) {
                    let got = {
                        let mut got = false;
                        let mut lines = Vec::new();
                        let mut state = async_lock(&client_state);
                        {
                            let stream = state.stream.as_mut().ok_or("asynchronous client is closed")?;
                            while let Some(line) = stream.line() {
                                let line = String::from_utf8_lossy(&line).into_owned();
                                if response_line(&line) {
                                    responses += 1;
                                }
                                lines.push(line);
                                got = true;
                            }
                            if !got && stream.read(MAX_MESSAGE_BYTES * 64).map_err(|e| e.to_string())? {
                                got = true;
                            }
                        }
                        state.replies.extend(lines);
                        got
                    };
                    if !got {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                let mut state = async_lock(&client_state);
                if responses < count && state.error.is_none() {
                    state.error = Some("asynchronous client ended before all replies".into());
                }
                Ok(())
            })();
            if let Err(error) = result {
                async_lock(&client_state).error = Some(error);
            }
            client_done.store(true, Ordering::Release);
            client_ready.notify_all();
        });
        self.async_run = Some(AsyncRun {
            client: n,
            state,
            ready,
            sent,
            done,
            stop,
            poll_generation,
            session: Arc::new(Mutex::new(session)),
            server: Arc::new(Mutex::new(server)),
            client_thread: Some(client_thread),
            grace: false,
        });
        Ok(())
    }

    fn run_async_block(&mut self, block: Vec<Vec<u8>>) -> Result<(), String> {
        let (session, server, poll_generation, stop, done) = {
            let run = self.async_run.as_ref().ok_or("async block without async")?;
            (run.session.clone(), run.server.clone(), run.poll_generation.clone(), run.stop.clone(), run.done.clone())
        };
        let driver_done = Arc::new(AtomicBool::new(false));
        let driver_error = Arc::new(Mutex::new(None::<String>));
        let mut driver = std::mem::take(self);
        let done_for_driver = driver_done.clone();
        let error_for_driver = driver_error.clone();
        struct DoneGuard(Arc<AtomicBool>);
        impl Drop for DoneGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let handle = std::thread::spawn(move || {
            let _guard = DoneGuard(done_for_driver);
            let mut result = Ok(());
            for line in block {
                if let Err(error) = driver.line(&line) {
                    result = Err(error);
                    break;
                }
            }
            driver.cancel_async();
            if let Err(error) = result {
                *async_lock(&error_for_driver) = Some(error);
            }
            driver
        });
        let mut control_error = None;
        while !driver_done.load(Ordering::Acquire) {
            poll_generation.fetch_add(1, Ordering::AcqRel);
            if control_error.is_none() {
                let result = {
                    let mut session = async_lock(&session);
                    let mut server = async_lock(&server);
                    server.poll(&mut session, 0);
                    session.service().map_err(|e| e.to_string())
                };
                if let Err(error) = result {
                    control_error = Some(error);
                    stop.store(true, Ordering::Release);
                    done.store(true, Ordering::Release);
                }
            }
            if !driver_done.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let mut driver = handle.join().map_err(|_| "asynchronous driver thread panicked".to_owned())?;
        let driver_error = async_lock(&driver_error).take();
        if let Some(error) = driver_error {
            control_error.get_or_insert(error);
        }
        let session = Arc::try_unwrap(session)
            .map_err(|_| "asynchronous session is still shared".to_owned())?
            .into_inner()
            .map_err(|_| "session lock poisoned".to_owned())?;
        let server = Arc::try_unwrap(server)
            .map_err(|_| "asynchronous server is still shared".to_owned())?
            .into_inner()
            .map_err(|_| "server lock poisoned".to_owned())?;
        driver.session = Some(session);
        if let Some(sockets) = driver.sockets.as_mut() {
            sockets.server = server;
        }
        *self = driver;
        if let Some(error) = control_error {
            Err(error)
        } else {
            Ok(())
        }
    }

    fn queue_async(&mut self, n: u32, message: &[u8]) -> Result<(), String> {
        if self.async_run.as_ref().is_none_or(|run| run.client != n) {
            return Err("request is not for the asynchronous client".into());
        }
        self.record(n, b'>', message);
        let run = self.async_run.as_ref().ok_or("no asynchronous client")?;
        let mut state = async_lock(&run.state);
        if state.pending.len() >= state.count {
            return Err("too many asynchronous requests".into());
        }
        state.pending.push(message.to_vec());
        if state.pending.len() == state.count {
            run.ready.notify_one();
        }
        Ok(())
    }

    fn prepare_async_send(&mut self, n: u32) -> Result<(), String> {
        if self.async_run.as_ref().is_none_or(|run| run.client == n) {
            return Ok(());
        }
        {
            let run = self.async_run.as_ref().ok_or("no asynchronous client")?;
            let state = async_lock(&run.state);
            if state.pending.len() < state.count {
                return Err("queue every asynchronous request before another client".into());
            }
        }
        let run = self.async_run.as_mut().ok_or("no asynchronous client")?;
        if run.done.load(Ordering::Acquire) && !run.sent.load(Ordering::Acquire) {
            return Err("asynchronous client failed before sending".into());
        }
        while run.poll_generation.load(Ordering::Acquire) == 0 {
            std::thread::yield_now();
        }
        if !run.grace {
            std::thread::sleep(Duration::from_millis(50)); // rust/tests/slow_load.rs starts watchers past TAKEOVER
            run.grace = true;
        }
        Ok(())
    }
}

impl Replay {

    fn finish_async(&mut self, n: u32) -> Result<(), String> {
        if self.async_run.as_ref().is_none_or(|run| run.client != n) {
            return Err("wait is not for the asynchronous client".into());
        }
        {
            let run = self.async_run.as_ref().ok_or("no asynchronous client")?;
            let state = async_lock(&run.state);
            if state.pending.len() < state.count {
                return Err("wait before every asynchronous request was queued".into());
            }
        }
        let mut run = self.async_run.take().ok_or("no asynchronous client")?;
        run.stop.store(true, Ordering::Release);
        if let Some(handle) = run.client_thread.take() {
            handle.join().map_err(|_| "asynchronous client thread panicked".to_owned())?;
        }
        let (stream, error, replies) = {
            let mut state = async_lock(&run.state);
            let mut lines = Vec::new();
            if let Some(stream) = state.stream.as_mut() {
                while stream.read(MAX_MESSAGE_BYTES * 64).map_err(|e| e.to_string())? {}
                while let Some(line) = stream.line() {
                    lines.push(String::from_utf8_lossy(&line).into_owned());
                }
            }
            state.replies.extend(lines);
            (state.stream.take(), state.error.clone(), std::mem::take(&mut state.replies))
        };
        if let Some(sockets) = self.sockets.as_mut() {
            sockets.clients.insert(n, Connection::Socket(stream));
        }
        for reply in &replies {
            self.record(n, b'<', reply.as_bytes());
        }
        if let Some(error) = error {
            Err(error)
        } else {
            Ok(())
        }
    }

    fn cancel_async(&mut self) {
        if let Some(run) = self.async_run.as_mut() {
            run.stop.store(true, Ordering::Release);
            run.done.store(true, Ordering::Release);
            run.ready.notify_all();
            if let Some(handle) = run.client_thread.take() {
                let _ = handle.join();
            }
        }
        self.async_run = None;
    }

    fn over_socket_async(&mut self, n: u32, message: &[u8]) -> Result<Vec<String>, String> {
        let replies = {
            let sockets = self.sockets.as_mut().ok_or("no sockets")?;
            let path = sockets.path.clone();
            let connection = match sockets.clients.entry(n) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let socket = local_transport::connect(&path).map_err(|e| format!("connect: {e}"))?;
                    e.insert(Connection::Socket(Some(Stream::with_descriptors(socket, true).map_err(|e| e.to_string())?)))
                }
            };
            match connection {
                Connection::Socket(Some(stream)) => {
                    let replies = exchange_async(stream, message)?;
                    let closed = stream.eof;
                    if closed {
                        *connection = Connection::Socket(None);
                    }
                    match (message.len() > MAX_MESSAGE_BYTES, closed) {
                        (true, false) => Err(format!("the server took a line of {} bytes, past its limit", message.len())),
                        (false, true) => Err(format!("the server closed client {n}'s connection")),
                        _ => Ok(replies),
                    }
                }
                Connection::Socket(None) => Err(format!("client {n}'s connection was closed by the server")),
                Connection::Local(_) => Err("a direct client cannot run during asynchronous replay".into()),
            }
        }?;
        for reply in &replies {
            self.record(n, b'<', reply.as_bytes());
        }
        Ok(replies)
    }
}

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let mut r = Replay::default();
    let mut from = None;
    let mut socket = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--socket" {
            socket = true;
        } else if a == "--fixture" {
            let Some(f) = args.next() else { return 2 };
            let Some((key, path)) = f.split_once('=') else { return 2 };
            r.fixtures.insert(key.to_owned(), generic(Path::new(path)));
        } else if from.is_none() {
            from = Some(a);
        } else {
            return 2;
        }
    }
    let Some(from) = from else {
        eprintln!("usage: oscairn-replay-rust [--socket] [--fixture KEY=PATH]... TRANSCRIPT|-");
        return 2;
    };
    // A data folder of the run's own, so a transcript never sees the user's: <data>.
    let data = std::env::temp_dir().join(format!("oscairn-replay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    if std::fs::create_dir_all(&data).is_err() {
        eprintln!("cannot make {}", data.display());
        return 2;
    }
    std::env::set_var("OSCAIRN_DATA_HOME", &data);
    // The renders are offline, timed by no device: wall-clock deadline misses are not counted (issue 712).
    std::env::set_var("OSCAIRN_DEADLINE_MISSES", "off");
    // As replay.cpp: the load guard would make a render depend on machine speed (issue 350).
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    let data_path = generic(&data);
    mark(format!("! fixture data {data_path}").as_bytes());
    r.fixtures.insert("data".into(), data_path);
    r.live = from == "-";
    // The endpoint's folder, private as the transport requires; short, for sun_path.
    let folder = std::env::temp_dir().join(format!("oscairn-rs-{}", std::process::id()));
    if socket {
        if let Err(e) = local_transport::make_private_directory(&folder) {
            eprintln!("cannot make {}: {e}", folder.display());
            return 2;
        }
        r.sockets = Some(Sockets { server: LocalServer::new(), path: folder.join("c.sock"), clients: BTreeMap::new() });
    }
    let input: Box<dyn BufRead> = if r.live {
        Box::new(std::io::stdin().lock())
    } else {
        match std::fs::File::open(&from) {
            Ok(f) => Box::new(std::io::BufReader::new(f)),
            Err(_) => {
                eprintln!("cannot read {from}");
                return 2;
            }
        }
    };
    let directive = |text: &[u8]| -> Option<(u32, String)> {
        let at = text.iter().take_while(|c| c.is_ascii_digit()).count();
        if text.get(at) != Some(&b'!') {
            return None;
        }
        let client = if at == 0 {
            1
        } else {
            std::str::from_utf8(text.get(..at)?).ok()?.parse().ok()?
        };
        let rest = String::from_utf8_lossy(text.get(at + 2..).unwrap_or_default());
        Some((client, rest.split_whitespace().next()?.to_owned()))
    };
    let mut lines = input.split(b'\n').enumerate();
    let mut status = 0;
    while let Some((number, text)) = lines.next() {
        let Ok(text) = text else { break };
        let mut line_number = number + 1;
        let result = (|| -> Result<(), String> {
            let async_client = directive(&text).and_then(|(client, word)| (word == "async").then_some(client));
            if let Some(client) = async_client {
                r.line(&text)?;
                let mut block = Vec::new();
                let mut waited = false;
                for (next_number, next_text) in lines.by_ref() {
                    line_number = next_number + 1;
                    let next_text = next_text.map_err(|_| "input read failed".to_owned())?;
                    let is_wait = directive(&next_text).is_some_and(|(other, word)| word == "wait" && other == client);
                    if is_wait {
                        block.push(next_text);
                        waited = true;
                        break;
                    }
                    let request_at = next_text.iter().take_while(|c| c.is_ascii_digit()).count();
                    let is_request = next_text.get(request_at).is_some_and(|c| *c == b'>' || *c == b'<');
                    let is_comment = next_text.is_empty() || next_text.first() == Some(&b'#');
                    if !is_request && !is_comment {
                        return Err("async block allows only client lines and wait".into());
                    }
                    block.push(next_text);
                }
                if !waited {
                    return Err("async without wait".into());
                }
                r.run_async_block(block)?;
            } else {
                r.line(&text)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("{from}:{line_number}: {e}");
            status = 1;
            break;
        }
    }
    if r.repeat.is_some() && status == 0 {
        eprintln!("{from}: ! repeat without ! end");
        status = 1;
    }
    r.cancel_async();
    r.clients.clear();
    r.sockets = None;
    r.audio = None;
    r.session = None;
    let _ = std::fs::remove_dir_all(&data);
    if socket {
        let _ = std::fs::remove_dir_all(&folder);
    }
    status
}
