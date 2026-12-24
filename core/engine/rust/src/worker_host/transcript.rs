// SPDX-License-Identifier: AGPL-3.0-or-later
//! #23 stage 2's differential: everything the engine hands a worker, written to a transcript per worker process in the
//! folder OSCAIRN_WORKER_TRANSCRIPT names, in the format WorkerHost.cpp's recorder writes (worker/replay.rs reads it), so
//! the C++ and Rust engine sides' transcripts of one test compare byte for byte. Only in the build of the recording tests
//! (cargo feature "transcript", CMake's OSCAIRN_WORKER_TRANSCRIPT): a block's record, a lock and a file write on the audio
//! thread, exists nowhere else.
use crate::bindings::{oscairn_worker_fused, oscairn_worker_shared as Shared};
use crate::worker::sys::Socket;
use crate::worker::wire;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::Mutex;

const MAX_EVENTS: u32 = crate::bindings::OSCAIRN_WORKER_MAX_EVENTS;
const MAX_PARAMETERS: u32 = crate::bindings::OSCAIRN_WORKER_MAX_PARAMETERS;
const MAX_CONTEXTS: u32 = oscairn_clap_sys::OSCAIRN_VOICE_BUDGET_MAX_CONTEXTS;
const MAX_FUSED: u32 = crate::bindings::OSCAIRN_WORKER_MAX_FUSED;

struct Files {
    files: BTreeMap<Socket, File>, // by socket: a restarted worker's begins a new file
    paths: BTreeMap<Socket, PathBuf>,
    asked: BTreeMap<Socket, (Vec<u8>, Vec<u8>)>, // for the next request: the folder it names, and the one asked for
}
static FILES: Mutex<Files> = Mutex::new(Files { files: BTreeMap::new(), paths: BTreeMap::new(), asked: BTreeMap::new() });
static MADE: AtomicU32 = AtomicU32::new(0);

fn held() -> std::sync::MutexGuard<'static, Files> {
    FILES.lock().unwrap_or_else(|e| e.into_inner())
}
fn bytes_of<T>(v: &T) -> &[u8] {
    // SAFETY: a plain value's own bytes, read for its size.
    unsafe { std::slice::from_raw_parts((v as *const T).cast::<u8>(), size_of::<T>()) }
}
fn put(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(b);
}

/// A worker started (Init sent): a new transcript for its socket.
pub fn begin(socket: Socket, rate: f64, frames: u32, offline: u8) {
    let Some(folder) = std::env::var_os("OSCAIRN_WORKER_TRANSCRIPT").filter(|f| !f.is_empty()) else { return };
    let mut f = held();
    f.files.remove(&socket);
    let path = Path::new(&folder).join(format!("{}-{}.wt", std::process::id(), MADE.fetch_add(1, SeqCst)));
    f.paths.insert(socket, path.clone());
    let Ok(mut file) = File::create(&path) else { return };
    let mut out = b"OSCAIRN-WORKER-TRANSCRIPT 1\n".to_vec();
    put(&mut out, b"I");
    put(&mut out, &rate.to_ne_bytes());
    put(&mut out, &frames.to_ne_bytes());
    put(&mut out, &[offline]);
    let _ = file.write_all(&out);
    f.files.insert(socket, file);
}
/// A path made relative, as std::filesystem's relative_path: its root (and a Windows drive) left out.
fn relative(p: &Path) -> PathBuf {
    p.components().filter(|c| matches!(c, Component::Normal(_) | Component::CurDir | Component::ParentDir)).collect()
}
/// The next request's last argument is `sent`, a sandboxed worker's stand-in for the folder `asked`, which is recorded: the
/// stand-in is random and gone by the replay.
#[cfg(target_os = "linux")]
pub fn asked(socket: Socket, sent: &[u8], asked: &[u8]) {
    held().asked.insert(socket, (sent.to_vec(), asked.to_vec()));
}
/// A message the engine sent: a request ('S'), or ('A') an answer to the worker's request or an attach's byte. A folder a
/// request loads state from is copied beside the transcript (its path under FILE.d), as it was then, for the replay.
pub fn message(socket: Socket, m: &[u8], answer: bool) {
    let mut f = held();
    let Some(path) = f.paths.get(&socket).cloned() else { return };
    if !f.files.contains_key(&socket) {
        return;
    }
    let mut m = std::borrow::Cow::Borrowed(m);
    if !answer {
        if let Some((sent, asked)) = f.asked.remove(&socket).filter(|(sent, _)| m.ends_with(sent)) {
            let mut w = wire::Writer(m[..m.len() - sent.len() - 4].to_vec()); // its length before it
            w.str(&asked);
            m = w.0.into();
        }
    }
    if !answer && m.len() > 9 && (m[0] == wire::LOAD_STATE || m[0] == wire::LOAD_SNAPSHOT || m[0] == wire::PREPARE_SNAPSHOT) {
        let mut r = wire::Reader { data: m.to_vec(), at: 5 };
        if let Ok(from) = r.raw() {
            #[cfg(unix)]
            let from = PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&from));
            #[cfg(windows)]
            let from = PathBuf::from(String::from_utf8_lossy(&from).into_owned());
            let mut d = path.into_os_string();
            d.push(".d");
            let to = PathBuf::from(d).join(relative(&from));
            if from.is_absolute() && from.is_dir() && !to.exists() {
                let _ = std::fs::create_dir_all(&to);
                copy_tree(&from, &to);
            }
        }
    }
    let mut out = vec![if answer { b'A' } else { b'S' }];
    put(&mut out, &(m.len() as u32).to_ne_bytes());
    put(&mut out, &m);
    if let Some(file) = f.files.get_mut(&socket) {
        let _ = file.write_all(&out);
    }
}
fn copy_tree(from: &Path, to: &Path) {
    let Ok(entries) = std::fs::read_dir(from) else { return };
    for e in entries.flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            let _ = std::fs::create_dir_all(&target);
            copy_tree(&e.path(), &target);
        } else {
            let _ = std::fs::copy(e.path(), &target);
        }
    }
}
/// A node's shared block handed over, as the engine made it.
pub fn shared(socket: Socket, s: &Shared, size: usize) {
    let mut f = held();
    let Some(file) = f.files.get_mut(&socket) else { return };
    let mut out = vec![b'F'];
    put(&mut out, &(size as u64).to_ne_bytes());
    for v in [
        s.inputChannels,
        s.outputChannels,
        s.ringOutChannels,
        s.maxFrames,
        s.parameterCount,
        s.inputPool,
        s.outputPool,
        s.request.load(SeqCst),
        s.done.load(SeqCst),
        s.published,
    ] {
        put(&mut out, &v.to_ne_bytes());
    }
    put(&mut out, &s.sampleRate.to_ne_bytes());
    for i in 0..s.parameterCount.min(MAX_PARAMETERS) as usize {
        put(&mut out, &s.parameterValues[i].load(SeqCst).to_ne_bytes());
    }
    let _ = file.write_all(&out);
}
/// A block handed to node `node` of the worker: what the engine wrote before its request, with the engine's sizes (the
/// worker may overwrite the block's).
pub fn block(socket: Socket, node: u32, sequence: u32, s: &Shared, inputs: u32, capacity: u32) {
    let mut f = held();
    let Some(file) = f.files.get_mut(&socket) else { return };
    let mut out = vec![b'B'];
    put(&mut out, &node.to_ne_bytes());
    put(&mut out, &sequence.to_ne_bytes());
    for v in [
        s.frames,
        s.eventCount,
        s.hasTransport,
        s.restedBlocks,
        s.restedFrames,
        s.ringOut,
        s.setLimits,
        s.voiceLimit,
        s.voiceContextCount,
        s.panic.load(SeqCst),
        s.fusedCount,
        s.published,
    ] {
        put(&mut out, &v.to_ne_bytes());
    }
    if s.hasTransport != 0 {
        put(&mut out, bytes_of(&s.transport));
    }
    for c in &s.voiceContexts[..s.voiceContextCount.min(MAX_CONTEXTS) as usize] {
        put(&mut out, bytes_of(c));
    }
    for x in &s.fused[..s.fusedCount.min(MAX_FUSED) as usize] {
        put(&mut out, bytes_of::<oscairn_worker_fused>(x));
    }
    for e in &s.events[..s.eventCount.min(MAX_EVENTS) as usize] {
        put(&mut out, bytes_of(e));
    }
    let pool = s.inputPool;
    if pool == 0 {
        put(&mut out, &0u32.to_ne_bytes());
    } else {
        // SAFETY: the block's input pool, placed by the engine at attach: its count, then that many bytes.
        unsafe {
            let p = (s as *const Shared).cast::<u8>().add(pool as usize);
            let used = p.cast::<u32>().read();
            put(&mut out, &used.to_ne_bytes());
            put(&mut out, std::slice::from_raw_parts(p.add(8), used as usize));
        }
    }
    let frames = s.frames.min(capacity);
    let planes = if s.fusedCount != 0 { 0 } else { inputs }; // a group's input the worker mixes
    put(&mut out, &planes.to_ne_bytes());
    for c in 0..planes {
        // SAFETY: the block's input planes, placed by the engine's capacity.
        unsafe {
            let p = (s as *const Shared).add(1).cast::<f32>().add(c as usize * capacity as usize);
            put(&mut out, std::slice::from_raw_parts(p.cast::<u8>(), 4 * frames as usize));
        }
    }
    let _ = file.write_all(&out);
}
