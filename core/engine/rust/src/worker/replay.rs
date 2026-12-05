// SPDX-License-Identifier: AGPL-3.0-or-later
//! #23 stage 2's differential: transcripts of what the engine handed its workers (recorded by the C++ engine side,
//! WorkerHost.cpp's OSCAIRN_WORKER_TRANSCRIPT), replayed against two worker programs at once, each step's answers and
//! each block's results compared. A test, run by CTest's worker-replay with OSCAIRN_WORKER_REPLAY set to
//! "FOLDER|WORKER_A|WORKER_B"; without it, nothing to do.
//!
//! A transcript, after its first line: records of one byte's kind. 'I' rate f64, frames u32, offline u8: a worker started.
//! 'S' size u32, bytes: a message the engine sent. 'F' size u64, then u32 inputChannels, outputChannels, ringOutChannels,
//! maxFrames, parameterCount, inputPool, outputPool, request, done, published, f64 sampleRate, parameterCount f64 values:
//! a shared block handed over. 'B' node u32, sequence u32, then u32 frames, eventCount, hasTransport, restedBlocks,
//! restedFrames, ringOut, setLimits, voiceLimit, voiceContextCount, panic, fusedCount, published; the transport if any,
//! the voice contexts, the fused routes, the events, the input pool's used bytes u32 and the bytes, planes u32 and each
//! plane's frames floats: a block handed to a node.
use super::sys::{self, Socket};
use super::wire::*;
use super::{Doorbell, Shared, NONE};
use std::collections::HashMap;
use std::ffi::c_int;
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

/// A mapping of a file of ours, shared with a worker.
struct Mapped {
    memory: *mut u8,
    bytes: usize,
    file: std::fs::File,
}
impl Mapped {
    fn new(bytes: usize) -> Mapped {
        use std::os::fd::AsRawFd;
        static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!("oscairn-replay-{}-{}", std::process::id(), MADE.fetch_add(1, Relaxed)));
        let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).expect("a shared file");
        let _ = std::fs::remove_file(&path);
        file.set_len(bytes as u64).expect("its size");
        let dup = file.try_clone().expect("a descriptor to map");
        let (memory, bytes) = sys::map_shared(dup.as_raw_fd(), bytes, "too small").expect("mapped");
        std::mem::forget(dup); // map_shared closed it
        Mapped { memory, bytes, file }
    }
    fn fd(&self) -> c_int {
        use std::os::fd::AsRawFd;
        self.file.as_raw_fd()
    }
}
impl Drop for Mapped {
    fn drop(&mut self) {
        sys::unmap(self.memory, self.bytes);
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
        let (mine, theirs) = sys::socket_pair().expect("a socket pair");
        let child = sys::spawn_with_socket(&self.program, theirs).expect("the worker started");
        sys::close_socket(theirs);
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
        self.scratch.join(path.trim_start_matches('/')).to_string_lossy().into_owned()
    }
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
    let kept = files.join(path.trim_start_matches('/'));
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

/// The replay of one transcript against the two children: Err names the first difference.
struct Replay<'a> {
    records: Records,
    children: &'a mut [Child; 2],
    name: String,
    exchanges: u64,
    blocks: u64,
    files: PathBuf, // the folders the recorder kept beside the transcript
}
impl Replay<'_> {
    fn differs(&self, what: &str, a: &[u8], b: &[u8]) -> String {
        let at = a.iter().zip(b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
        let show = |m: &[u8]| String::from_utf8_lossy(&m[at.saturating_sub(16)..(at + 48).min(m.len())]).escape_debug().to_string();
        format!(
            "{}: record at byte {}: {what} differs at byte {at} of {} and {}: {:?} against {:?}",
            self.name,
            self.records.at,
            a.len(),
            b.len(),
            show(a),
            show(b)
        )
    }
    /// The engine's next answer ('A'), when the next record is one; None where the recorded exchange had none here (the
    /// replayed workers asked what the recorded one did not), which the caller answers itself.
    fn answer(&mut self) -> Option<Vec<u8>> {
        if self.records.data.get(self.records.at) != Some(&b'A') {
            return None;
        }
        self.records.u8();
        let n = self.records.u32() as usize;
        Some(self.records.take(n).to_vec())
    }
    /// A request and its answers: the workers' requests to the engine answered as recorded, an attach completed.
    fn exchange(&mut self, request: Vec<u8>) -> Result<(), String> {
        self.exchanges += 1;
        let op = request[0];
        let mut folders = [None, None];
        for (i, c) in self.children.iter_mut().enumerate() {
            let (m, folder) = rewrite(c, &request, &self.files);
            folders[i] = folder;
            c.send(&m);
        }
        let mut attached = false;
        let last = loop {
            let replies = [self.children[0].receive(), self.children[1].receive()];
            let (a, b) = (normal(&self.children[0], op, &replies[0]), normal(&self.children[1], op, &replies[1]));
            if a != b {
                return Err(self.differs(&format!("the answer to op {op}"), &a, &b));
            }
            match a.first().copied() {
                Some(RESOLVE_ASSET | RESERVE | CREATE_ASSET | LIBRARY_ROOT | RESOLVE_SAMPLE) => {
                    let answer = self.answer().unwrap_or_else(|| [&[FAILED][..], b"not in the transcript"].concat());
                    self.children.iter_mut().for_each(|c| c.send(&answer));
                }
                Some(DONE) if (op == LOAD || op == CREATE_EFFECT_CONTEXT) && !attached => {
                    attached = true;
                    let index = u32::from_ne_bytes(a.get(1..5).and_then(|b| b.try_into().ok()).unwrap_or_default());
                    let flag = self.answer().unwrap_or_else(|| vec![0]); // a load the recording failed: kept without a block
                    self.children.iter_mut().for_each(|c| c.send(&flag));
                    if flag.first() == Some(&1) {
                        self.attach(index)?;
                    }
                }
                _ => break a,
            }
        };
        if last.first() == Some(&DONE) && op == DESTROY_NODE && request.len() >= 5 {
            let index = u32::from_ne_bytes(request[1..5].try_into().unwrap_or_default());
            self.children.iter_mut().for_each(|c| drop(c.blocks.remove(&index)));
        }
        if saves(op) {
            let mut trees = [Vec::new(), Vec::new()];
            for (i, f) in folders.iter().enumerate() {
                if let Some(f) = f {
                    tree(f, f, &mut trees[i]);
                }
            }
            if trees[0] != trees[1] {
                return Err(self.differs("the saved folder", &trees[0], &trees[1]));
            }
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
    /// A shared block as the engine made it, handed to each child.
    fn attach(&mut self, index: u32) -> Result<(), String> {
        if self.records.u8() != b'F' {
            return Err(format!("{}: record at byte {}: expected a shared block", self.name, self.records.at));
        }
        let (size, header, rate, values) = self.shared_record();
        for c in self.children.iter_mut() {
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
            if !c.dead && sys::send_descriptor(c.socket, m.fd()).is_err() {
                c.dead = true;
            }
            c.blocks.insert(index, m);
        }
        Ok(())
    }
    /// A block handed to a node of each child, and what each made of it.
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
        let planes = self.records.u32() as usize;
        let audio = self.records.take(planes * 4 * frames as usize).to_vec();
        self.blocks += 1;
        let mut results_of = Vec::new();
        for c in self.children.iter_mut() {
            let Some(m) = c.blocks.get(&node) else {
                results_of.push(vec![("no block", Vec::new())]);
                continue;
            };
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
            let bell = c.bell.as_ref().map(|b| b.memory.cast::<Doorbell>());
            if let Some(b) = bell {
                // SAFETY: our doorbell.
                let b = unsafe { &*b };
                b.ring.fetch_add(1, SeqCst);
                sys::wake(&b.ring);
            }
        }
        for c in self.children.iter_mut() {
            let Some(m) = c.blocks.get(&node) else { continue };
            // SAFETY: our block.
            let sh = unsafe { &*m.memory.cast::<Shared>() };
            let until = std::time::Instant::now() + Duration::from_secs(20);
            loop {
                let done = sh.done.load(Acquire);
                if done == sequence || c.dead || std::time::Instant::now() > until {
                    break;
                }
                sys::wait_shared(&sh.done, done, Duration::from_millis(50));
            }
            sh.waiting.store(0, SeqCst);
            results_of.push(if sh.done.load(Acquire) == sequence { results(m.memory.cast()) } else { vec![("not done", Vec::new())] });
        }
        if results_of[0].len() != results_of[1].len() {
            return Err(format!("{}: block of node {node} ({sequence}): one worker rendered it and the other did not", self.name));
        }
        for ((name, a), (_, b)) in results_of[0].iter().zip(&results_of[1]) {
            if a != b {
                return Err(self.differs(&format!("block {sequence} of node {node}: {name}"), a, b));
            }
        }
        Ok(())
    }
    fn run(&mut self) -> Result<(), String> {
        let first = self.records.data.iter().position(|&b| b == b'\n').map_or(0, |n| n + 1);
        if !self.records.data.starts_with(b"OSCAIRN-WORKER-TRANSCRIPT 1\n") {
            return Err(format!("{}: not a worker transcript", self.name));
        }
        self.records.at = first;
        while !self.records.done() {
            match self.records.u8() {
                b'I' => {
                    let (rate, frames, offline) = (self.records.f64(), self.records.u32(), self.records.u8());
                    let mut init = Writer::default();
                    init.u8(INIT).f64(rate).u32(frames).u8(offline);
                    for c in self.children.iter_mut() {
                        c.start();
                        c.send(&init.0);
                        let fd = c.bell.as_ref().map_or(-1, Mapped::fd);
                        let sent = sys::send_descriptor(c.socket, fd);
                        if std::env::var_os("OSCAIRN_WORKER_REPLAY_TRACE").is_some() {
                            eprintln!("init to {}: socket {} bell {fd}: {sent:?} dead {}", c.program, c.socket, c.dead);
                        }
                        if sent.is_err() {
                            c.dead = true;
                        }
                    }
                    let (a, b) = (self.children[0].receive(), self.children[1].receive());
                    if a != b {
                        return Err(self.differs("the answer to Init", &a, &b));
                    }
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
                // An answer or a block the replayed workers did not ask for (the recorded worker asked more): passed over.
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
#[test]
fn worker_replay() {
    let Ok(setting) = std::env::var("OSCAIRN_WORKER_REPLAY") else { return };
    let parts: Vec<&str> = setting.split('|').collect();
    let [folder, a, b] = parts[..] else { panic!("OSCAIRN_WORKER_REPLAY is FOLDER|WORKER_A|WORKER_B") };
    sys::ignore_broken_pipes();
    let mut names: Vec<PathBuf> =
        std::fs::read_dir(folder).expect("the transcripts' folder").flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wt")).collect();
    names.sort();
    assert!(!names.is_empty(), "no transcripts in {folder}");
    let scratch = std::env::temp_dir().join(format!("oscairn-replay-{}", std::process::id()));
    let child = |program: &str, which: &str| Child {
        program: program.into(),
        scratch: scratch.join(which),
        process: None,
        socket: -1,
        bell: None,
        blocks: HashMap::new(),
        dead: true,
    };
    let (mut exchanges, mut blocks, mut failed) = (0, 0, Vec::new());
    for name in &names {
        let mut children = [child(a, "a"), child(b, "b")];
        let mut r = Replay {
            records: Records { data: std::fs::read(name).expect("a transcript"), at: 0 },
            children: &mut children,
            name: name.display().to_string(),
            exchanges: 0,
            blocks: 0,
            files: PathBuf::from(format!("{}.d", name.display())),
        };
        let began = std::time::Instant::now();
        let outcome = r.run();
        eprintln!("{}: {} exchanges, {} blocks, {:.1} s", r.name, r.exchanges, r.blocks, began.elapsed().as_secs_f64());
        (exchanges, blocks) = (exchanges + r.exchanges, blocks + r.blocks);
        children.iter_mut().for_each(Child::stop);
        if let Err(e) = outcome {
            eprintln!("DIFFERENT: {e}");
            failed.push(e);
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    println!("worker-replay: {} transcripts, {exchanges} exchanges, {blocks} blocks; {} differed", names.len(), failed.len());
    assert!(failed.is_empty(), "{} of {} transcripts differed", failed.len(), names.len());
}
