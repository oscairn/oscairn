// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell as the host of apps that run as programs of their own (RFC 0022; docs/control-protocol.md, "Apps"). On a
//! connection of its own to the engine it asks for each app's connection (`apps.connect`, with the manifest's
//! permissions), which comes back as a descriptor riding on the reply (`SCM_RIGHTS`), and starts the app's build with
//! it as descriptor 3 (`OSCAIRN_CONTROL_FD`), its data folder (`OSCAIRN_APP_DATA`, `AppData/<id>/`) and its stdout and
//! stderr appended to `Logs/apps/<id>.log` (begun afresh past 1 MB when it starts). The app never sees the socket.
//!
//! It sends an app the shell's requests (`apps.request`) and passes the answers back, and answers the requests apps
//! make of it by the musician's choice (`Registry::answerer`): a request goes to the app chosen, which is started if it
//! is not running, and its answer goes back to the asker.
//!
//! Nothing here runs on the UI thread: requests are queued to a thread of the host's own, and answers come back
//! through `post`. Quitting the shell stops its apps.
//!
//! shortcut: an app that exits is started again only when next asked, and the hang rule, the memory limit and the
//! bounded restarts of RFC 0022's step 2 are not carried over from the JUCE supervisor removed in #285; an app's own
//! request that several apps could answer with no choice made, or that only the shell's own apps answer, is canceled
//! rather than shown as a chooser over the asker. Both come with the apps' display path (steps 6 and 7).

use super::{Answerer, Manifest, Registry};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

/// An answer to one of the shell's requests: the result (empty: canceled), or why it could not be asked.
pub type Answer = Result<String, String>;

/// A log past this is begun afresh when the app starts.
const LOG_LIMIT: u64 = 1 << 20;
/// The longest line taken from the engine on this connection.
const MAX_LINE: usize = 2 << 20;

/// Held around this host's spawns and, where recvmsg cannot mark a received descriptor close-on-exec itself, from the
/// recvmsg to the mark: an app started meanwhile never inherits another app's connection.
pub(crate) static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());

enum Msg {
    /// From the shell: `action` with `argument` for `app`, answered through `post` with `token`.
    Ask { app: Box<Manifest>, action: String, argument: String, token: u64 },
    /// From the reader: a document, a descriptor that came with it, the connection's end (by its generation).
    Line(u64, Value),
    Fd(u64, OwnedFd),
    Closed(u64),
    Stop,
}

/// Where an answer goes: to the shell, or back to the app that asked (its request's number).
#[derive(Clone, Copy, Debug)]
enum To {
    Shell(u64),
    App(u64),
}

enum Pending {
    Connect(String),
    Request(To),
    Fire,
}

/// The host; dropping it stops the apps it started.
pub struct Host {
    tx: Sender<Msg>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Host {
    /// A host for the engine at `socket`: apps keep their data and logs in `data`, and `registry` says who answers
    /// an app's request (read again for each, so a choice made meanwhile holds).
    pub fn start(socket: PathBuf, data: Option<PathBuf>, registry: impl Fn() -> Registry + Send + 'static, post: impl Fn(u64, Answer) + Send + 'static) -> Host {
        let (tx, rx) = channel();
        let me = tx.clone();
        let thread = std::thread::Builder::new()
            .name("apps-host".into())
            .spawn(move || {
                Worker {
                    socket,
                    data,
                    registry: Box::new(registry),
                    post: Box::new(post),
                    tx: me,
                    stream: None,
                    generation: 0,
                    next: 0,
                    pending: HashMap::new(),
                    out: HashMap::new(),
                    fds: VecDeque::new(),
                    waiting: HashMap::new(),
                    starting: HashMap::new(),
                    children: HashMap::new(),
                }
                .run(rx)
            })
            .ok();
        Host { tx, thread }
    }

    /// Asks `app` for `action`; the answer comes through `post` with `token`.
    pub fn ask(&self, app: Manifest, action: &str, argument: &str, token: u64) {
        let _ = self.tx.send(Msg::Ask { app: Box::new(app), action: action.into(), argument: argument.into(), token });
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Worker {
    socket: PathBuf,
    data: Option<PathBuf>,
    registry: Box<dyn Fn() -> Registry + Send>,
    post: Box<dyn Fn(u64, Answer) + Send>,
    tx: Sender<Msg>,
    /// The connection to the engine and its generation (a reader's lines from an older one are let go).
    stream: Option<UnixStream>,
    generation: u64,
    next: u64,
    pending: HashMap<u64, Pending>,
    /// The engine's request numbers out to apps, and where each answer goes.
    out: HashMap<u64, To>,
    /// Descriptors received, for the apps.connect replies they rode on (one connection asked for at a time).
    fds: VecDeque<OwnedFd>,
    /// Requests waiting for their app to start.
    waiting: HashMap<String, Vec<(String, String, To)>>,
    /// The apps whose connection is asked for, to start when it comes.
    starting: HashMap<String, Manifest>,
    children: HashMap<String, Child>,
}

impl Worker {
    fn run(mut self, rx: Receiver<Msg>) {
        for msg in rx.iter() {
            match msg {
                Msg::Stop => break,
                Msg::Ask { app, action, argument, token } => self.ask(*app, action, argument, To::Shell(token)),
                Msg::Line(g, doc) if g == self.generation => self.line(doc),
                Msg::Fd(g, fd) if g == self.generation => self.fds.push_back(fd),
                Msg::Closed(g) if g == self.generation => self.lost("the engine's connection closed"),
                Msg::Line(..) | Msg::Fd(..) | Msg::Closed(_) => {}
            }
        }
        self.stop_apps();
    }

    /// The connection, made if there is none: a reader thread of its own passes each line and descriptor back.
    fn connection(&mut self) -> Result<(), String> {
        if self.stream.is_some() {
            return Ok(());
        }
        let stream = UnixStream::connect(&self.socket).map_err(|e| format!("cannot connect to the engine: {e}"))?;
        let reader = stream.try_clone().map_err(|e| e.to_string())?;
        self.generation += 1;
        let (g, tx) = (self.generation, self.tx.clone());
        std::thread::Builder::new().name("apps-host-reader".into()).spawn(move || read(reader, g, tx)).map_err(|e| e.to_string())?;
        self.stream = Some(stream);
        Ok(())
    }

    fn send(&mut self, method: &str, params: Value, pending: Pending) -> Result<(), String> {
        self.connection()?;
        self.next += 1;
        let line = json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}).to_string() + "\n";
        let stream = self.stream.as_mut().expect("connected");
        if let Err(e) = stream.write_all(line.as_bytes()) {
            self.lost(&format!("cannot write to the engine: {e}"));
            return Err(e.to_string());
        }
        self.pending.insert(self.next, pending);
        Ok(())
    }

    fn running(&mut self, app: &str) -> bool {
        self.children.get_mut(app).is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    fn ask(&mut self, app: Manifest, action: String, argument: String, to: To) {
        if self.running(&app.id) {
            return self.request(&app.id, action, argument, to);
        }
        let first = !self.waiting.contains_key(&app.id);
        self.waiting.entry(app.id.clone()).or_default().push((action, argument, to));
        if !first {
            return;
        }
        if app.executable.as_ref().is_none_or(|e| !e.is_file()) {
            return self.fail_waiting(&app.id, &format!("{} has no build for this computer", app.name));
        }
        self.children.remove(&app.id);
        let (id, params) = (app.id.clone(), json!({"app": app.id, "permissions": app.permissions}));
        self.starting.insert(id.clone(), app);
        if let Err(e) = self.send("apps.connect", params, Pending::Connect(id.clone())) {
            self.fail_waiting(&id, &e);
        }
    }

    fn request(&mut self, app: &str, action: String, argument: String, to: To) {
        if let Err(e) = self.send("apps.request", json!({"app": app, "action": action, "argument": argument}), Pending::Request(to)) {
            self.answer(to, Err(e));
        }
    }

    fn answer(&mut self, to: To, answer: Answer) {
        match to {
            To::Shell(token) => (self.post)(token, answer),
            // A request that cannot be passed on is a cancel to the app that asked.
            To::App(request) => {
                let _ = self.send("apps.answer", json!({"request": request, "result": answer.unwrap_or_default()}), Pending::Fire);
            }
        }
    }

    fn fail_waiting(&mut self, app: &str, why: &str) {
        self.starting.remove(app);
        for (_, _, to) in self.waiting.remove(app).unwrap_or_default() {
            self.answer(to, Err(why.into()));
        }
    }

    fn line(&mut self, doc: Value) {
        if let Some(method) = doc["method"].as_str() {
            let p = &doc["params"];
            match method {
                "apps.answered" => {
                    if let Some(to) = p["request"].as_u64().and_then(|n| self.out.remove(&n)) {
                        self.answer(to, Ok(p["result"].as_str().unwrap_or_default().into()));
                    }
                }
                "apps.requested" => self.requested(p),
                _ => {}
            }
            return;
        }
        let Some(pending) = doc["id"].as_u64().and_then(|id| self.pending.remove(&id)) else { return };
        let error = doc["error"]["message"].as_str().map(String::from).or_else(|| doc.get("error").map(|e| e.to_string()));
        match pending {
            Pending::Fire => {}
            Pending::Request(to) => match (error, doc["result"]["request"].as_u64()) {
                (None, Some(n)) => {
                    self.out.insert(n, to);
                }
                (e, _) => self.answer(to, Err(e.unwrap_or_else(|| "the engine's answer has no request".into()))),
            },
            Pending::Connect(app) => {
                // Only a reply that made a connection carries one: a refusal takes none, so the next app's is not
                // paired with this reply.
                let fd = if error.is_none() { self.fds.pop_front() } else { None };
                let Some(manifest) = self.starting.remove(&app) else { return };
                match (error, fd) {
                    (Some(e), _) => self.fail_waiting(&app, &format!("the engine made no connection for {}: {e}", manifest.name)),
                    (None, None) => self.fail_waiting(&app, "the engine's connection for the app did not come"),
                    (None, Some(fd)) => match self.spawn(&manifest, fd) {
                        Ok(child) => {
                            self.children.insert(app.clone(), child);
                            for (action, argument, to) in self.waiting.remove(&app).unwrap_or_default() {
                                self.request(&app, action, argument, to);
                            }
                        }
                        Err(e) => self.fail_waiting(&app, &format!("{} did not start: {e}", manifest.name)),
                    },
                }
            }
        }
    }

    /// An app asks its host: the app chosen for the action answers, if it is another app's process.
    fn requested(&mut self, p: &Value) {
        let Some(request) = p["request"].as_u64() else { return };
        let (asker, action, argument) = (p["app"].as_str().unwrap_or_default(), p["action"].as_str().unwrap_or_default(), p["argument"].as_str().unwrap_or_default());
        let registry = (self.registry)();
        let target = match registry.answerer(action) {
            Answerer::One(o) if !o.built_in && o.app != asker => registry.app(&o.app).cloned(),
            _ => None,
        };
        match target {
            Some(app) => self.ask(app, action.into(), argument.into(), To::App(request)),
            None => self.answer(To::App(request), Ok(String::new())),
        }
    }

    /// The engine's connection is gone: everything out is answered as failed, and the next request connects again.
    /// The apps lose theirs too and end; they are started again when next asked.
    fn lost(&mut self, why: &str) {
        self.stream = None;
        self.fds.clear();
        let pending: Vec<Pending> = self.pending.drain().map(|(_, p)| p).collect();
        let out: Vec<To> = self.out.drain().map(|(_, t)| t).collect();
        for p in pending {
            match p {
                Pending::Request(To::Shell(t)) => (self.post)(t, Err(why.into())),
                Pending::Connect(app) => {
                    self.starting.remove(&app);
                    for (_, _, to) in self.waiting.remove(&app).unwrap_or_default() {
                        if let To::Shell(t) = to {
                            (self.post)(t, Err(why.into()));
                        }
                    }
                }
                _ => {}
            }
        }
        for to in out {
            if let To::Shell(t) = to {
                (self.post)(t, Err(why.into()));
            }
        }
    }

    fn spawn(&self, app: &Manifest, fd: OwnedFd) -> Result<Child, String> {
        let exe = app.executable.clone().ok_or("no build")?;
        let data = self.data.as_ref().map(|d| d.join("AppData").join(&app.id));
        let log = self.data.as_ref().map(|d| d.join("Logs/apps").join(format!("{}.log", app.id)));
        let mut command = Command::new(&exe);
        command.current_dir(&app.folder).stdin(Stdio::null()).env("OSCAIRN_CONTROL_FD", "3");
        if let Some(data) = &data {
            std::fs::create_dir_all(data).map_err(|e| format!("its data folder: {e}"))?;
            command.env("OSCAIRN_APP_DATA", data);
        }
        match log.as_ref().and_then(|l| open_log(l).ok()) {
            Some(file) => {
                command.stdout(file.try_clone().map_err(|e| e.to_string())?).stderr(file);
            }
            None => {
                command.stdout(Stdio::null()).stderr(Stdio::null());
            }
        }
        let raw: RawFd = fd.as_raw_fd();
        // SAFETY: between fork and exec only async-signal-safe calls: dup2 and fcntl on descriptors this process owns.
        unsafe {
            command.pre_exec(move || {
                if raw == 3 {
                    // dup2 onto itself would leave close-on-exec set.
                    if libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                } else if libc::dup2(raw, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = {
            let _held = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
            command.spawn().map_err(|e| e.to_string())
        };
        drop(fd); // the app holds its end now; this process's copy goes
        child
    }

    /// The apps started are asked to stop (SIGTERM), and killed if still there after a second.
    fn stop_apps(&mut self) {
        for c in self.children.values() {
            // SAFETY: a signal to a child of this process, by its ID.
            unsafe { libc::kill(c.id() as libc::pid_t, libc::SIGTERM) };
        }
        let until = Instant::now() + Duration::from_secs(1);
        for c in self.children.values_mut() {
            while matches!(c.try_wait(), Ok(None)) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// The app's log, appended to; begun afresh past LOG_LIMIT.
fn open_log(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let fresh = std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_LIMIT);
    std::fs::OpenOptions::new().create(true).append(!fresh).write(true).truncate(fresh).open(path)
}

/// Reads the engine's lines, and the descriptors that ride on them, until the connection ends.
fn read(stream: UnixStream, generation: u64, tx: Sender<Msg>) {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let (n, fds) = match receive(&stream, &mut chunk) {
            Ok(r) => r,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock) => continue,
            Err(_) => break,
        };
        for fd in fds {
            let _ = tx.send(Msg::Fd(generation, fd));
        }
        if n == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..n]);
        while let Some(end) = buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=end).collect();
            if let Ok(doc) = serde_json::from_slice::<Value>(&line) {
                if tx.send(Msg::Line(generation, doc)).is_err() {
                    return;
                }
            }
        }
        if buffer.len() > MAX_LINE {
            break; // not the engine's
        }
    }
    let _ = tx.send(Msg::Closed(generation));
}

/// One `recvmsg`: the bytes read and any descriptors with them, each close-on-exec from the moment it is received:
/// on Linux by `MSG_CMSG_CLOEXEC`, elsewhere (macOS has no such flag) with `SPAWNING` held until it is marked.
fn receive(stream: &UnixStream, into: &mut [u8]) -> std::io::Result<(usize, Vec<OwnedFd>)> {
    #[cfg(target_os = "linux")]
    let flags = libc::MSG_CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let (flags, _held) = {
        // Waited for without the lock, so a spawn is never held up by a quiet connection; then read without blocking.
        let mut ready = libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd, live for the call.
        if unsafe { libc::poll(&mut ready, 1, -1) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        (libc::MSG_DONTWAIT, SPAWNING.lock().unwrap_or_else(|e| e.into_inner()))
    };
    // Room for a few descriptors' control message; the engine sends one per apps.connect reply.
    let mut control = [0u64; 16];
    let mut io = libc::iovec { iov_base: into.as_mut_ptr().cast(), iov_len: into.len() };
    // SAFETY: msghdr is plain data; every pointer in it is to a live buffer of the length given.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut io;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = std::mem::size_of_val(&control) as _;
    // SAFETY: the descriptor is the stream's own and the message's buffers outlive the call.
    let n = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut message, flags) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut fds = Vec::new();
    // SAFETY: the CMSG macros walk the control buffer recvmsg filled, within msg_controllen.
    unsafe {
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(header).cast::<RawFd>();
                let count = ((*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / std::mem::size_of::<RawFd>();
                for i in 0..count {
                    let fd = std::ptr::read_unaligned(data.add(i));
                    #[cfg(not(target_os = "linux"))]
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    fds.push(OwnedFd::from_raw_fd(fd));
                }
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
    }
    Ok((n as usize, fds))
}
