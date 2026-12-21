// SPDX-License-Identifier: AGPL-3.0-or-later
//! #23 stage 2's recorded vectors: transcripts of what the engine handed its workers (recorded by the engine side,
//! WorkerHost.cpp's OSCAIRN_WORKER_TRANSCRIPT), thinned, and what the C++ worker made of each (core/engine/tests/
//! worker-vectors/<target>), replayed to the Rust worker with each answer, saved folder and block's results compared by
//! hash. worker_record records them (CTest's worker-vectors-record, OSCAIRN_WORKER_RECORD); worker_vectors checks them
//! (worker-vectors, OSCAIRN_WORKER_VECTORS). Without the setting, nothing to do.
//!
//! A transcript, after its first line: records of one byte's kind. 'I' rate f64, frames u32, offline u8: a worker started.
//! 'S' size u32, bytes: a message the engine sent. 'F' size u64, then u32 inputChannels, outputChannels, ringOutChannels,
//! maxFrames, parameterCount, inputPool, outputPool, request, done, published, f64 sampleRate, parameterCount f64 values:
//! a shared block handed over. 'B' node u32, sequence u32, then u32 frames, eventCount, hasTransport, restedBlocks,
//! restedFrames, ringOut, setLimits, voiceLimit, voiceContextCount, panic, fusedCount, published; the transport if any,
//! the voice contexts, the fused routes, the events, the input pool's used bytes u32 and the bytes, planes u32 and each
//! plane's frames floats (none where planes has its high bit set: generated() makes them): a block handed to a node.
use super::sys::{self, Mapping as Mapped, Socket};
use super::wire::*;
use super::{Doorbell, Shared, NONE};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::*;
use std::time::Duration;

/// A transcript's records, read in order.
struct Records {
    data: Vec<u8>,
    at: usize,
}
impl Records {
    fn take(&mut self, n: usize) -> &[u8] {
        let n = n.min(self.data.len() - self.at);
        self.at += n;
        &self.data[self.at - n..self.at]
    }
    fn u8(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }
    fn u32(&mut self) -> u32 {
        u32::from_ne_bytes(self.take(4).try_into().unwrap_or_default())
    }
    fn u64(&mut self) -> u64 {
        u64::from_ne_bytes(self.take(8).try_into().unwrap_or_default())
    }
    fn f64(&mut self) -> f64 {
        f64::from_bits(self.u64())
    }
    fn done(&self) -> bool {
        self.at >= self.data.len()
    }
}

/// One worker program being replayed to.
struct Child {
    program: String,
    scratch: PathBuf, // where its state folders go, the recorded paths beneath
    process: Option<std::process::Child>,
    socket: Socket,
    bell: Option<Mapped>,
    blocks: HashMap<u32, Mapped>,
    dead: bool,
}
impl Child {
    fn start(&mut self) {
        self.stop();
        let (child, mine) = sys::start_worker(&self.program).expect("the worker started");
        self.process = Some(child);
        self.socket = mine;
        self.dead = false;
        let bell = Mapped::new(size_of::<Doorbell>());
        // SAFETY: our mapping, a doorbell long.
        let b = unsafe { &*bell.memory.cast::<Doorbell>() };
        for w in [&b.rendering, &b.serving, &b.faulted] {
            w.store(NONE, SeqCst);
        }
        self.bell = Some(bell);
    }
    fn stop(&mut self) {
        if let Some(mut p) = self.process.take() {
            sys::close_socket(self.socket);
            let _ = p.kill();
            let _ = p.wait();
        }
        self.blocks.clear();
        self.bell = None;
    }
    fn send(&mut self, m: &[u8]) {
        if !self.dead && send(self.socket, m).is_err() {
            self.dead = true;
        }
    }
    fn receive(&mut self) -> Vec<u8> {
        if self.dead {
            return b"\xffdead".to_vec();
        }
        match receive(self.socket) {
            Ok(m) => {
                if std::env::var_os("OSCAIRN_WORKER_REPLAY_TRACE").is_some() {
                    eprintln!("{}: {:?}", self.program, &m[..m.len().min(8)]);
                }
                m
            }
            Err(e) => {
                self.dead = true;
                format!("\u{ff}{e}").into_bytes()
            }
        }
    }
    /// A recorded path beneath this child's scratch folder.
    fn moved(&self, path: &str) -> String {
        self.scratch.join(relative(path)).to_string_lossy().into_owned()
    }
}
/// An absolute path without its root (and drive), as std::filesystem's relative_path.
fn relative(path: &str) -> PathBuf {
    Path::new(path).components().filter(|c| matches!(c, std::path::Component::Normal(_))).collect()
}

/// The ops whose last string is a state folder of the engine's.
fn state_op(op: u8) -> bool {
    matches!(op, SAVE_STATE | LOAD_STATE | SAVE_SNAPSHOT | LOAD_SNAPSHOT | PREPARE_SNAPSHOT | SAVE_SOUND)
}
fn saves(op: u8) -> bool {
    matches!(op, SAVE_STATE | SAVE_SNAPSHOT | SAVE_SOUND)
}
/// A request with its state folder moved beneath the child's scratch folder (a loaded one copied there first when it was
/// saved outside the transcript and is still there), and the folder.
fn rewrite(child: &Child, m: &[u8], files: &Path) -> (Vec<u8>, Option<PathBuf>) {
    if m.len() < 5 || !state_op(m[0]) {
        return (m.to_vec(), None);
    }
    let head = if m[0] == SAVE_SOUND { 9 } else { 5 };
    let mut r = Reader { data: m.to_vec(), at: head };
    let Ok(path) = r.str() else { return (m.to_vec(), None) };
    let moved = child.moved(&path);
    // A folder loaded that the replay did not save: the copy the recorder kept (FILE.d), else the folder if it is still there.
    let kept = files.join(relative(&path));
    if !saves(m[0]) && !Path::new(&moved).exists() {
        if kept.is_dir() {
            copy_tree(&kept, Path::new(&moved));
        } else if Path::new(&path).is_dir() {
            copy_tree(Path::new(&path), Path::new(&moved));
        }
    }
    let mut out = m[..head].to_vec();
    out.extend_from_slice(Writer::default().str(moved.as_bytes()).0.as_slice());
    (out, Some(PathBuf::from(moved)))
}
fn copy_tree(from: &Path, to: &Path) {
    let _ = std::fs::create_dir_all(to);
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            let _ = std::fs::copy(e.path(), target);
        }
    }
}
/// A saved folder's files, names and bytes, sorted (the bundle's working folders are gone once it is published).
fn tree(dir: &Path, base: &Path, out: &mut Vec<u8>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        out.extend_from_slice(p.strip_prefix(base).unwrap_or(&p).to_string_lossy().as_bytes());
        out.push(0);
        if p.is_dir() {
            tree(&p, base, out);
        } else {
            out.extend_from_slice(&std::fs::read(&p).unwrap_or_default());
        }
    }
}

/// A worker's message as compared: its scratch folder named alike, and the events' parameter cookies (pointers in its
/// process) cleared in a Service reply.
fn normal(child: &Child, op: u8, m: &[u8]) -> Vec<u8> {
    let mut m = m.to_vec();
    // A struct sent whole: its tail padding is the worker's stack, not an answer (the C++ worker's is not zeroed).
    let pad = |m: &mut Vec<u8>, at: usize, size: usize, fields: usize| {
        if at + size <= m.len() {
            m[at + fields..at + size].fill(0);
        }
    };
    if op == EFFECT_RESOURCES && m.first() == Some(&DONE) {
        pad(&mut m, 2, size_of::<oscairn_clap_sys::oscairn_effect_resources_t>(), super::EFFECT_RESOURCES_FIELDS);
    }
    if op == SOUND_CONTEXTS && m.first() == Some(&DONE) && m.len() >= 5 {
        let size = size_of::<oscairn_clap_sys::oscairn_sound_context_info_t>();
        for i in 0..u32::from_ne_bytes(m[1..5].try_into().unwrap_or_default()) as usize {
            pad(&mut m, 5 + size * i, size, super::SOUND_CONTEXT_FIELDS);
        }
    }
    if op == SERVICE && m.first() == Some(&DONE) && m.len() >= 5 {
        let n = u32::from_ne_bytes(m[1..5].try_into().unwrap_or_default()) as usize;
        for i in 0..n {
            let at = 5 + 64 * i;
            if at + 64 <= m.len() {
                clear_cookie(&mut m[at..at + 64]);
            }
        }
    }
    let scratch = child.scratch.to_string_lossy().into_owned().into_bytes();
    let mut out = Vec::with_capacity(m.len());
    let mut i = 0;
    while i < m.len() {
        if m[i..].starts_with(&scratch) {
            out.extend_from_slice(b"<scratch>");
            i += scratch.len();
        } else {
            out.push(m[i]);
            i += 1;
        }
    }
    out
}
/// A parameter event's cookie (a pointer in the plugin's process) cleared.
fn clear_cookie(e: &mut [u8]) {
    let space = u16::from_ne_bytes([e[4], e[5]]);
    let kind = u16::from_ne_bytes([e[6], e[7]]);
    if space == 0 && (kind == 5 || kind == 6) {
        e[24..32].fill(0);
    }
}

/// What a worker wrote of a block, the fields that do not depend on time, as bytes to compare, each named.
fn results(s: *mut Shared) -> Vec<(&'static str, Vec<u8>)> {
    // SAFETY: a block of ours the worker is done with.
    unsafe {
        let sh = &*s;
        let mut out: Vec<(&'static str, Vec<u8>)> = Vec::new();
        let u = |v: u32| v.to_ne_bytes().to_vec();
        let q = |v: u64| v.to_ne_bytes().to_vec();
        out.push(("ok", u(sh.ok)));
        let count = sh.outputCount.min(super::MAX_OUTPUT_EVENTS);
        out.push(("outputCount", u(count)));
        let mut events = Vec::new();
        for e in &sh.outputs[..count as usize] {
            let mut b = e.0;
            clear_cookie(&mut b);
            events.extend_from_slice(&b);
        }
        out.push(("outputs", events));
        let pool = super::pool(s, sh.outputPool);
        if let Some(p) = pool.as_ref() {
            out.push(("outputPool", p.bytes[..p.used as usize].to_vec()));
        }
        let frames = sh.frames.min(sh.maxFrames) as usize;
        let mut audio = Vec::new();
        for c in 0..sh.outputChannels {
            let plane = std::slice::from_raw_parts(super::plane(s, sh.inputChannels + c), frames);
            plane.iter().for_each(|x| audio.extend_from_slice(&x.to_bits().to_ne_bytes()));
        }
        out.push(("audio", audio));
        out.push(("asleep", u(sh.asleep.load(SeqCst))));
        out.push(("restful", u(sh.restful.load(SeqCst))));
        out.push(("reset", u(sh.reset)));
        out.push(("activeVoices", u(sh.activeVoices)));
        out.push(("voiceCost", q(sh.voiceCost.to_bits())));
        let notes = sh.voiceNoteCount.min(super::MAX_VOICE_NOTES) as usize;
        out.push(("voiceNotes", std::slice::from_raw_parts(sh.voiceNotes.as_ptr().cast::<u8>(), notes * size_of_val(&sh.voiceNotes[0])).to_vec()));
        let lists = sh.importanceCount.min(super::MAX_CONTEXTS) as usize;
        let mut importance = Vec::new();
        for l in &sh.importance[..lists] {
            importance.extend_from_slice(&l.context.to_ne_bytes());
            importance.extend_from_slice(&l.voices.to_ne_bytes());
            importance.extend_from_slice(&l.count.to_ne_bytes());
            importance.extend_from_slice(&l.weight.to_bits().to_ne_bytes());
            let n = u32::from(l.count).min(super::MAX_LEAST) as usize;
            importance.extend_from_slice(std::slice::from_raw_parts(l.least.as_ptr().cast::<u8>(), n * size_of_val(&l.least[0])));
        }
        out.push(("importance", importance));
        for (name, v) in [
            ("blocks", &sh.blocks),
            ("droppedEvents", &sh.droppedEvents),
            ("processErrors", &sh.processErrors),
            ("controlSilences", &sh.controlSilences),
            ("idleBlocks", &sh.idleBlocks),
            ("outputDrops", &sh.outputDrops),
        ] {
            out.push((name, q(v.load(SeqCst))));
        }
        let params = (sh.parameterCount as usize).min(super::MAX_PARAMETERS);
        out.push(("parameterValues", sh.parameterValues[..params].iter().flat_map(|v| v.load(SeqCst).to_ne_bytes()).collect()));
        out.push(("crashed", u(sh.crashed.load(SeqCst))));
        out
    }
}

/// FNV-1a over a check's bytes: what the expected file keeps of it.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}
const EXPECT_HEADER: &[u8] = b"OSCAIRN-WORKER-EXPECT 1\n";

/// What the replay does with each check (an answer, a saved folder, a block's results): keeps its hash, or compares it with
/// the one kept.
enum Mode {
    Record(Vec<u64>),
    Check(Vec<u64>, usize),
}

/// The replay of one transcript against a worker: Err names the first difference from what was recorded.
struct Replay<'a> {
    records: Records,
    child: &'a mut Child,
    mode: Mode,
    name: String,
    exchanges: u64,
    blocks: u64,
    files: PathBuf,                // the folders the recorder kept beside the transcript
    dirs: Vec<(Vec<u8>, Vec<u8>)>, // the recording's build and source folders, and this build's
}
/// The strings in a message that begin with `from`, beginning with `to` instead (a string is its u32 length, then its bytes).
fn moved_dirs(m: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    if from == to || from.is_empty() {
        return m.to_vec();
    }
    let mut out = Vec::with_capacity(m.len());
    let mut i = 0;
    while i < m.len() {
        let length = if i >= 4 { u32::from_ne_bytes(m[i - 4..i].try_into().unwrap_or_default()) as usize } else { 0 };
        if m[i..].starts_with(from) && length >= from.len() && i + length <= m.len() && out.len() >= 4 {
            let at = out.len() - 4;
            out[at..].copy_from_slice(&((length - from.len() + to.len()) as u32).to_ne_bytes());
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(m[i]);
            i += 1;
        }
    }
    out
}
impl Replay<'_> {
    /// A message of the recording's, its folders this build's.
    fn here(&self, m: &[u8]) -> Vec<u8> {
        self.dirs.iter().fold(m.to_vec(), |m, (recorded, current)| moved_dirs(&m, recorded, current))
    }
    /// A message of this build's, its folders the recording's.
    fn there(&self, m: &[u8]) -> Vec<u8> {
        self.dirs.iter().fold(m.to_vec(), |m, (recorded, current)| moved_dirs(&m, current, recorded))
    }
    fn check(&mut self, what: &dyn Fn() -> String, bytes: &[u8]) -> Result<(), String> {
        let h = fnv(bytes);
        match &mut self.mode {
            Mode::Record(kept) => kept.push(h),
            Mode::Check(kept, at) => {
                let want = kept.get(*at).copied();
                *at += 1;
                if want != Some(h) {
                    let show = String::from_utf8_lossy(&bytes[..bytes.len().min(96)]).escape_debug().to_string();
                    return Err(format!(
                        "{}: record at byte {}: check {}, {}, differs from the recording ({} bytes now: {show:?})",
                        self.name,
                        self.records.at,
                        *at - 1,
                        what(),
                        bytes.len()
                    ));
                }
            }
        }
        Ok(())
    }
    /// The engine's next answer ('A'), when the next record is one; None where the recorded exchange had none here (the
    /// replayed worker asked what the recorded one did not), which the caller answers itself.
    fn answer(&mut self) -> Option<Vec<u8>> {
        if self.records.data.get(self.records.at) != Some(&b'A') {
            return None;
        }
        self.records.u8();
        let n = self.records.u32() as usize;
        Some(self.records.take(n).to_vec())
    }
    /// A request and its answers: the worker's requests to the engine answered as recorded, an attach completed.
    fn exchange(&mut self, request: Vec<u8>) -> Result<(), String> {
        self.exchanges += 1;
        let op = request[0];
        let (m, folder) = rewrite(self.child, &request, &self.files);
        let m = self.here(&m);
        self.child.send(&m);
        let mut attached = false;
        let last = loop {
            let reply = self.child.receive();
            let a = self.there(&normal(self.child, op, &reply));
            self.check(&|| format!("the answer to op {op}"), &a)?;
            match a.first().copied() {
                Some(RESOLVE_ASSET | RESERVE | CREATE_ASSET | LIBRARY_ROOT | RESOLVE_SAMPLE | ITEMS) => {
                    let answer = self.answer().unwrap_or_else(|| [&[FAILED][..], b"not in the transcript"].concat());
                    let answer = self.here(&answer);
                    self.child.send(&answer);
                }
                Some(DONE) if (op == LOAD || op == CREATE_EFFECT_CONTEXT) && !attached => {
                    attached = true;
                    let index = u32::from_ne_bytes(a.get(1..5).and_then(|b| b.try_into().ok()).unwrap_or_default());
                    let flag = self.answer().unwrap_or_else(|| vec![0]); // a load the recording failed: kept without a block
                    self.child.send(&flag);
                    if flag.first() == Some(&1) {
                        self.attach(index)?;
                    }
                }
                _ => break a,
            }
        };
        if last.first() == Some(&DONE) && op == DESTROY_NODE && request.len() >= 5 {
            let index = u32::from_ne_bytes(request[1..5].try_into().unwrap_or_default());
            drop(self.child.blocks.remove(&index));
        }
        if saves(op) {
            let mut saved = Vec::new();
            if let Some(f) = &folder {
                tree(f, f, &mut saved);
            }
            self.check(&|| "the saved folder".into(), &saved)?;
        }
        Ok(())
    }
    /// An 'F' record past its kind: the block's size, its ten header words, its rate and its parameter values.
    fn shared_record(&mut self) -> (usize, Vec<u32>, f64, Vec<u64>) {
        let size = self.records.u64() as usize;
        let header: Vec<u32> = (0..10).map(|_| self.records.u32()).collect();
        let rate = self.records.f64();
        let values = (0..header[4].min(super::MAX_PARAMETERS as u32)).map(|_| self.records.u64()).collect();
        (size, header, rate, values)
    }
    /// A shared block as the engine made it, handed to the worker.
    fn attach(&mut self, index: u32) -> Result<(), String> {
        if self.records.u8() != b'F' {
            return Err(format!("{}: record at byte {}: expected a shared block", self.name, self.records.at));
        }
        let (size, header, rate, values) = self.shared_record();
        let c = &mut *self.child;
        let m = Mapped::new(size);
        // SAFETY: our new mapping, at least a header long (the engine's size).
        let s = unsafe { &mut *m.memory.cast::<Shared>() };
        (s.inputChannels, s.outputChannels, s.ringOutChannels, s.maxFrames, s.parameterCount, s.inputPool, s.outputPool) =
            (header[0], header[1], header[2], header[3], header[4], header[5], header[6]);
        s.request.store(header[7], SeqCst);
        s.done.store(header[8], SeqCst);
        s.published = header[9];
        s.sampleRate = rate;
        for (i, v) in values.iter().enumerate() {
            s.parameterValues[i].store(*v, SeqCst);
        }
        if !c.dead && m.send(c.socket).is_err() {
            c.dead = true;
        }
        c.blocks.insert(index, m);
        Ok(())
    }
    /// A block handed to a node of the worker, and what it made of it.
    fn block(&mut self) -> Result<(), String> {
        let node = self.records.u32();
        let sequence = self.records.u32();
        let f: Vec<u32> = (0..12).map(|_| self.records.u32()).collect();
        let (frames, events, transport, contexts, fused) = (f[0], f[1], f[2] != 0, f[8], f[10]);
        let transport = if transport { Some(self.records.take(size_of::<crate::bindings::clap_event_transport_t>()).to_vec()) } else { None };
        let contexts = self.records.take(size_of::<crate::bindings::oscairn_voice_budget_context_t>() * contexts.min(super::MAX_CONTEXTS) as usize).to_vec();
        let fused = self.records.take(size_of::<super::Fused>() * fused.min(super::MAX_FUSED) as usize).to_vec();
        let events = self.records.take(64 * events.min(super::MAX_EVENTS) as usize).to_vec();
        let used = self.records.u32() as usize;
        let pool = self.records.take(used).to_vec();
        let planes = self.records.u32();
        let audio = if planes & GENERATED != 0 {
            generated(sequence, planes & !GENERATED, frames)
        } else {
            self.records.take(planes as usize * 4 * frames as usize).to_vec()
        };
        let planes = (planes & !GENERATED) as usize;
        self.blocks += 1;
        let c = &mut *self.child;
        let results_of = 'r: {
            let Some(m) = c.blocks.get(&node) else { break 'r vec![("no block", Vec::new())] };
            let s = m.memory.cast::<Shared>();
            // SAFETY: our block; the worker is done with the last one (we waited), and reads this one only after the request.
            unsafe {
                let sh = &mut *s;
                sh.frames = frames;
                sh.eventCount = f[1];
                sh.hasTransport = f[2];
                sh.restedBlocks = f[3];
                sh.restedFrames = f[4];
                sh.ringOut = f[5];
                sh.setLimits = f[6];
                sh.voiceLimit = f[7];
                sh.voiceContextCount = f[8];
                sh.panic.store(f[9], SeqCst);
                sh.fusedCount = f[10];
                sh.published = f[11];
                sh.spinNs = 0;
                if let Some(t) = &transport {
                    std::ptr::copy_nonoverlapping(t.as_ptr(), (&raw mut sh.transport).cast::<u8>(), t.len());
                }
                std::ptr::copy_nonoverlapping(contexts.as_ptr(), sh.voiceContexts.as_mut_ptr().cast::<u8>(), contexts.len());
                std::ptr::copy_nonoverlapping(fused.as_ptr(), sh.fused.as_mut_ptr().cast::<u8>(), fused.len());
                std::ptr::copy_nonoverlapping(events.as_ptr(), sh.events.as_mut_ptr().cast::<u8>(), events.len());
                if let Some(p) = super::pool(s, sh.inputPool).as_mut() {
                    p.used = pool.len() as u32;
                    p.bytes[..pool.len()].copy_from_slice(&pool);
                }
                for c in 0..planes.min(sh.inputChannels as usize) {
                    let plane = super::plane(s, c as u32).cast::<u8>();
                    std::ptr::copy_nonoverlapping(audio.as_ptr().add(c * 4 * frames as usize), plane, 4 * frames as usize);
                }
                sh.waiting.store(1, SeqCst);
                sh.request.store(sequence, Release);
            }
            if let Some(bell) = &c.bell {
                // SAFETY: our doorbell.
                let b = unsafe { &*bell.memory.cast::<Doorbell>() };
                b.ring.fetch_add(1, SeqCst);
                sys::wake(&b.ring, bell.event);
            }
            // SAFETY: our block.
            let sh = unsafe { &*m.memory.cast::<Shared>() };
            let until = sys::steady_ns().saturating_add(Duration::from_secs(20).as_nanos() as i64);
            loop {
                let done = sh.done.load(Acquire);
                if done == sequence || c.dead || sys::steady_ns() > until {
                    break;
                }
                sys::wait_shared(&sh.done, done, Duration::from_millis(50), m.event);
            }
            sh.waiting.store(0, SeqCst);
            if sh.done.load(Acquire) == sequence {
                results(m.memory.cast())
            } else {
                vec![("not done", Vec::new())]
            }
        };
        let names: Vec<&str> = results_of.iter().map(|r| r.0).collect();
        let mut bytes = Vec::new();
        for (name, v) in &results_of {
            bytes.extend_from_slice(name.as_bytes());
            bytes.extend_from_slice(&(v.len() as u32).to_ne_bytes());
            bytes.extend_from_slice(v);
        }
        self.check(&|| format!("block {sequence} of node {node} ({})", names.join(", ")), &bytes)
    }
    fn run(&mut self) -> Result<(), String> {
        let first = self.records.data.iter().position(|&b| b == b'\n').map_or(0, |n| n + 1);
        if !self.records.data.starts_with(TRANSCRIPT_HEADER) {
            return Err(format!("{}: not a worker transcript", self.name));
        }
        self.records.at = first;
        while !self.records.done() {
            match self.records.u8() {
                b'I' => {
                    let (rate, frames, offline) = (self.records.f64(), self.records.u32(), self.records.u8());
                    let mut init = Writer::default();
                    init.u8(INIT).f64(rate).u32(frames).u8(offline);
                    let c = &mut *self.child;
                    c.start();
                    c.send(&init.0);
                    if c.bell.as_ref().map_or(Err("no doorbell".into()), |b| b.send(c.socket)).is_err() {
                        c.dead = true;
                    }
                    let a = self.child.receive();
                    self.check(&|| "the answer to Init".into(), &a)?;
                }
                b'S' => {
                    let n = self.records.u32() as usize;
                    let m = self.records.take(n).to_vec();
                    if std::env::var_os("OSCAIRN_WORKER_REPLAY_TRACE").is_some() {
                        eprintln!("request {:?}", &m[..m.len().min(12)]);
                    }
                    if !m.is_empty() {
                        self.exchange(m)?;
                    }
                }
                b'B' => self.block()?,
                // An answer or a block the replayed worker did not ask for (the recorded worker asked more): passed over.
                b'A' => {
                    let n = self.records.u32() as usize;
                    self.records.take(n);
                }
                b'F' => {
                    self.shared_record();
                }
                other => return Err(format!("{}: record at byte {}: unknown kind {other}", self.name, self.records.at)),
            }
        }
        Ok(())
    }
}
const TRANSCRIPT_HEADER: &[u8] = b"OSCAIRN-WORKER-TRANSCRIPT 1\n";

/// A block's planes count with this bit: its input audio is generated(), not stored.
const GENERATED: u32 = 1 << 31;
/// A block's input audio made from its sequence (integers only, so every target makes the same floats): within ±0.5.
fn generated(sequence: u32, planes: u32, frames: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(planes as usize * frames as usize * 4);
    for c in 0..planes {
        for i in 0..frames {
            let mut x = (u64::from(sequence) << 32 | u64::from(c) << 16 | u64::from(i)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            x ^= x >> 29;
            let v = (x >> 40) as i32 - (1 << 23); // 24 bits, centered
            out.extend_from_slice(&(v as f32 / (1 << 24) as f32).to_ne_bytes());
        }
    }
    out
}
/// A transcript with fewer blocks: every record but blocks, and of the blocks only the first `keep` after each request but
/// Service, which comes every few blocks (what a request changed is still rendered; the long runs between requests are
/// not), their input audio generated rather than kept (GENERATED). Valid to replay as it is: a worker takes any new
/// sequence number as a block, and any audio. None for a transcript that loads a plugin other than steady().
fn thinned(data: &[u8], keep: u32) -> Option<Vec<u8>> {
    let first = data.iter().position(|&b| b == b'\n').map_or(0, |n| n + 1);
    let mut r = Records { data: data.to_vec(), at: first };
    let mut out = data[..first].to_vec();
    let mut since = 0u32;
    while !r.done() {
        let start = r.at;
        let kind = r.u8();
        let mut kept = true;
        match kind {
            b'I' => {
                r.take(13);
            }
            b'S' | b'A' => {
                let n = r.u32() as usize;
                let m = r.take(n).to_vec();
                if m.first().is_some_and(|&op| kind == b'A' || op != SERVICE) {
                    since = 0;
                }
                if kind == b'S' && m.first() == Some(&LOAD) {
                    let path = Reader { data: m, at: 1 }.str().unwrap_or_default();
                    if !steady(&path) {
                        return None;
                    }
                }
            }
            b'F' => {
                r.u64();
                let header: Vec<u32> = (0..10).map(|_| r.u32()).collect();
                r.take(8 + 8 * header[4].min(super::MAX_PARAMETERS as u32) as usize);
            }
            b'B' => {
                r.take(8);
                let f: Vec<u32> = (0..12).map(|_| r.u32()).collect();
                if f[2] != 0 {
                    r.take(size_of::<crate::bindings::clap_event_transport_t>());
                }
                r.take(size_of::<crate::bindings::oscairn_voice_budget_context_t>() * f[8].min(super::MAX_CONTEXTS) as usize);
                r.take(size_of::<super::Fused>() * f[10].min(super::MAX_FUSED) as usize);
                r.take(64 * f[1].min(super::MAX_EVENTS) as usize);
                let used = r.u32() as usize;
                r.take(used);
                let at = r.at;
                let planes = r.u32();
                r.take(planes as usize * 4 * f[0] as usize);
                if since < keep {
                    out.extend_from_slice(&data[start..at]);
                    out.extend_from_slice(&(planes | GENERATED).to_ne_bytes());
                }
                kept = false;
                since += 1;
            }
            _ => {
                out.extend_from_slice(&data[start..]); // not ours to read: kept whole
                return Some(out);
            }
        }
        if kept {
            out.extend_from_slice(&data[start..r.at]);
        }
    }
    Some(out)
}
/// A plugin whose behavior is the test's alone, kept in the vectors: the CLAP host's and the engine's test fixtures that call
/// no libm (whose last bits vary between OS releases). Oscairn's plugins change with every plugin release, and their
/// version is in their description.
fn steady(path: &str) -> bool {
    let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    name.starts_with("kick-clap-fixture-")
        || ["oscairn-audio-fixture.clap", "oscairn-follower-fixture.clap", "oscairn-sysex-fixture.clap", "oscairn-audio-midi-fixture.clap"]
            .contains(&name.as_str())
}

fn child(program: &str, scratch: PathBuf) -> Child {
    Child { program: program.into(), scratch, process: None, socket: Socket::default(), bell: None, blocks: HashMap::new(), dead: true }
}
fn transcripts(folder: &Path) -> Vec<PathBuf> {
    let mut names: Vec<PathBuf> =
        std::fs::read_dir(folder).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wt")).collect()).unwrap_or_default();
    names.sort();
    names
}
/// One transcript replayed to a worker program in `mode`; what it kept, or the first difference.
fn replay(program: &str, name: &Path, data: Vec<u8>, mode: Mode, dirs: &[(Vec<u8>, Vec<u8>)], totals: &mut (u64, u64)) -> Result<Mode, String> {
    let scratch = std::env::temp_dir().join(format!("oscairn-replay-{}", std::process::id()));
    let mut c = child(program, scratch.clone());
    let mut r = Replay {
        records: Records { data, at: 0 },
        child: &mut c,
        mode,
        name: name.display().to_string(),
        exchanges: 0,
        blocks: 0,
        files: PathBuf::from(format!("{}.d", name.display())),
        dirs: dirs.to_vec(),
    };
    let outcome = r.run();
    *totals = (totals.0 + r.exchanges, totals.1 + r.blocks);
    let mode = std::mem::replace(&mut r.mode, Mode::Record(Vec::new()));
    c.stop();
    let _ = std::fs::remove_dir_all(&scratch);
    if let (Ok(()), Mode::Check(kept, at)) = (&outcome, &mode) {
        if *at != kept.len() {
            return Err(format!("{}: {at} checks made, {} recorded", name.display(), kept.len()));
        }
    }
    outcome.map(|()| mode)
}

/// The recording: OSCAIRN_WORKER_RECORD="TRANSCRIPTS|VECTORS|WORKER|DIRS". Each transcript in TRANSCRIPTS (WorkerHost.cpp's
/// recorder's) thinned into VECTORS with the folders it loads, and what WORKER answered to it beside it (NAME.expect).
/// DIRS: this build's folders, BUILD|SOURCE (kept in VECTORS/dirs), which a check in another build maps to its own.
#[test]
fn worker_record() {
    let Ok(setting) = std::env::var("OSCAIRN_WORKER_RECORD") else { return };
    let parts: Vec<&str> = setting.splitn(4, '|').collect();
    let [from, to, program, dirs] = parts[..] else { panic!("OSCAIRN_WORKER_RECORD is TRANSCRIPTS|VECTORS|WORKER|DIRS") };
    sys::ignore_broken_pipes();
    let names = transcripts(Path::new(from));
    assert!(!names.is_empty(), "no transcripts in {from}");
    let to = Path::new(to);
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).expect("the vectors' folder");
    std::fs::write(to.join("dirs"), dirs).expect("the recording's folders");
    let same = folders(dirs, dirs);
    let (mut totals, mut bytes, mut kept_count) = ((0, 0), 0, 0);
    for name in &names {
        let Some(data) = thinned(&std::fs::read(name).expect("a transcript"), BLOCKS_KEPT) else { continue };
        let target = to.join(format!("{kept_count:03}.wt"));
        kept_count += 1;
        std::fs::write(&target, &data).expect("the thinned transcript");
        let kept = PathBuf::from(format!("{}.d", name.display()));
        if kept.is_dir() {
            copy_tree(&kept, Path::new(&format!("{}.d", target.display())));
        }
        bytes += data.len();
        match replay(program, &target, data, Mode::Record(Vec::new()), &same, &mut totals) {
            Ok(Mode::Record(hashes)) => {
                let mut e = EXPECT_HEADER.to_vec();
                hashes.iter().for_each(|h| e.extend_from_slice(&h.to_le_bytes()));
                std::fs::write(target.with_extension("expect"), e).expect("the expected file");
            }
            Ok(Mode::Check(..)) => unreachable!(),
            Err(e) => panic!("{e}"),
        }
    }
    println!("worker-record: {kept_count} of {} transcripts, {} exchanges, {} blocks, {bytes} bytes of transcript", names.len(), totals.0, totals.1);
}
/// The recording's folders paired with this build's, the longest first (a build folder inside the source folder).
fn folders(recorded: &str, current: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut pairs: Vec<(Vec<u8>, Vec<u8>)> =
        recorded.split('|').zip(current.split('|')).map(|(a, b)| (a.trim().as_bytes().to_vec(), b.trim().as_bytes().to_vec())).collect();
    // Windows: a plugin's path as the worker describes it is the extended form (\\?\D:\a\...), not CMake's D:/a/...
    let extended = |p: &[u8]| [&br"\\?\"[..], &p.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect::<Vec<u8>>()].concat();
    let drive = |p: &[u8]| p.get(1..3) == Some(&b":/"[..]);
    let more: Vec<_> = pairs.iter().filter(|(a, b)| drive(a) && drive(b)).map(|(a, b)| (extended(a), extended(b))).collect();
    pairs.extend(more);
    pairs.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
    pairs
}
/// Blocks kept after each request when a transcript is thinned for the vectors.
const BLOCKS_KEPT: u32 = 16;

/// The check: OSCAIRN_WORKER_VECTORS="VECTORS|WORKER|DIRS" (DIRS as the recording's). Every transcript in VECTORS replayed
/// to WORKER, each answer, saved folder and block's results against what the recording's worker made of it (the C++
/// worker's, deleted after #23 stage 2).
#[test]
fn worker_vectors() {
    let Ok(setting) = std::env::var("OSCAIRN_WORKER_VECTORS") else { return };
    let parts: Vec<&str> = setting.splitn(3, '|').collect();
    let [folder, program, dirs] = parts[..] else { panic!("OSCAIRN_WORKER_VECTORS is VECTORS|WORKER|DIRS") };
    sys::ignore_broken_pipes();
    let names = transcripts(Path::new(folder));
    assert!(!names.is_empty(), "no transcripts in {folder}");
    let pairs = folders(&std::fs::read_to_string(Path::new(folder).join("dirs")).unwrap_or_default(), dirs);
    let (mut totals, mut failed) = ((0, 0), Vec::new());
    for name in &names {
        let expect = std::fs::read(name.with_extension("expect")).unwrap_or_default();
        assert!(expect.starts_with(EXPECT_HEADER), "{}: no expected file", name.display());
        let kept = expect[EXPECT_HEADER.len()..].chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap_or_default())).collect();
        if let Err(e) = replay(program, name, std::fs::read(name).expect("a transcript"), Mode::Check(kept, 0), &pairs, &mut totals) {
            eprintln!("DIFFERENT: {e}");
            failed.push(e);
        }
    }
    println!("worker-vectors: {} transcripts, {} exchanges, {} blocks; {} differed", names.len(), totals.0, totals.1, failed.len());
    assert!(failed.is_empty(), "{} of {} transcripts differed", failed.len(), names.len());
}
