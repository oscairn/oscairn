// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell as the host of apps that run as programs of their own (RFC 0022; docs/control-protocol.md, "Apps"). On a
//! connection of its own to the engine it asks for each app's connection (`apps.connect`, with the manifest's
//! permissions), which comes back as a descriptor riding on the reply (`SCM_RIGHTS`), and starts the app's build with
//! it as descriptor 3 (`OSCAIRN_CONTROL_FD`) and its data folder (`OSCAIRN_APP_DATA`, `AppData/<id>/`). The app never
//! sees the socket.
//!
//! It sends an app the shell's requests (`apps.request`) and passes the answers back, and answers the requests apps
//! make of it by the musician's choice (`Registry::answerer`): a request goes to the app chosen, which is started if it
//! is not running, and its answer goes back to the asker.
//!
//! Every start is admitted by the engine first (`memory.launch`; RFC 0025), with the manifest's `memory.reserve`, or the
//! most the app was measured to use here where that is more (`app-memory.json` in the data folder), up to its
//! `memory.max`. Refused, nothing starts and the asker hears why; where letting go of the next song, prepared ahead, would
//! make room, the person is asked first (`Offer`, answered by `let_next_go`), and yes asks again with `dropNext`. The
//! reservation is let go (`memory.closed`) when the app ends. One the engine lets go to make room (`app.close`, then
//! `app.kill`, asked of this host) is stopped, answered when it has ended, and is no crash.
//!
//! It supervises them (RFC 0022, "Containment"; #632), as the JUCE supervisor did before #285:
//! - **Crash:** an app that ends other than by exiting 0 is reported (`report`) and started again when next asked; past
//!   3 crashes in a minute it is not started until its crashes leave the minute.
//! - **Hang:** an app whose pings (`apps.status`, matched by the connection its process was started with, so an
//!   older one's silence never stops it) have gone unanswered 10 s is killed and reported, and the engine cancels what
//!   was asked of it.
//! - **Memory:** the footprint (macOS) or resident set (Linux) of its process group (it and what it starts) is read
//!   every 100 ms; over the manifest's `memory.max` for 3 s it is killed and reported. A process that leaves the group
//!   (`setsid`, `setpgid`) is neither counted nor killed with it. On Linux the kernel also holds it, under a delegated
//!   cgroup v2 subtree (`OSCAIRN_CGROUP`): the cgroup `apps/<id>` at `memory.min` its reservation and `memory.max` its
//!   maximum, which counts every process in it. Its cold pages may go to compressed swap, which counts as its memory
//!   here. Its first growth past its reservation is counted there (`memory.high`), for the engine to make room. Without one, `RLIMIT_AS` at ADDRESS_SPACE is only a backstop against an
//!   address space grown without end: address space is not memory used (Node 22 maps about 480 MB to use 40, a
//!   WebAssembly runtime reserves gigabytes per memory, V8's sandbox a terabyte), so any limit near `memory.max` stops
//!   apps that are well within it. macOS has no kernel limit to set; its malloc keeps freed blocks in
//!   the footprint, so an app is started with that cache off (`MallocLargeCache=0`). An app that names no maximum has DEFAULT_MAXIMUM.
//!   When the machine runs out of memory the kernel ends an app before a plugin's worker or this shell (OOM_SCORE), the
//!   one in front (as the device's compositor says) after the others (OOM_SCORE_FRONT).
//! - **Processes:** an app whose group has more than MOST_PROCESSES is killed and reported; its cgroup's `pids.max` holds
//!   it to as many (threads too).
//! - **What it is given:** of this process's environment only what `given` says, and no descriptor but its connection
//!   and its output. Its program is no link, nor in a linked folder of its package (`super::inside`).
//! - **Output:** its stdout and stderr go to a pipe this host reads: into `Logs/apps/<id>.log`, moved to `<id>.log.1`
//!   at 1 MB while it runs (2 MB at most on disk), the last 64 KiB kept for the report.
//! - **Updates:** an update installed beside its earlier version (`Manifest::trial`) has started cleanly once it has run
//!   CLEAN_START, or ended of itself (exit 0) before: the engine is told (`apps.started`) and the earlier versions go.
//!   One that ends any other way first is rolled back (`apps.failed`): the newest earlier version is the app again, its
//!   data folder as the update left it (RFC 0022, "Packaging").
//! - **Orphans:** each app leads a process group of its own, and a watcher (`/bin/sh`, in a group of its own too, so a
//!   signal to the shell's group does not end it first) holds a pipe from this process: when this process ends,
//!   however, the pipe closes and the watcher kills every app's group.
//!
//! - **Plugin UIs** (RFC 0048 step 7; `plugin_ui.rs`): a manifest bound to a plugin node is supervised the same way, and
//!   its connection asked for with the node (`apps.connect`'s `node`), which it alone then reaches. It gets no data folder;
//!   on Linux it enters a Landlock ruleset that leaves only shared memory writable (`plugin_ui::sandbox`), runs at nice
//!   PLUGIN_UI_NICE and, in its cgroup, at a lower CPU weight and at most PLUGIN_UI_CPU of the processor. Its memory is not
//!   measured into `app-memory.json` (its node's number is another plugin's tomorrow). `close` stops it with no report;
//!   OPEN of one that runs is answered at once with its group, for its window to be shown.
//!
//! Nothing here runs on the UI thread: requests are queued to a thread of the host's own, and answers come back
//! through `post`. Quitting the shell stops its apps.
//!
//! shortcut: the hang rule does not know which app is in front: the front app's 5 s "not responding" with Wait and
//! Close, its restart at once, Open again and the report's Details come with the apps' display path (steps 6 and 7).
//! An app's own request that several apps could answer with no choice made, or that only the shell's own apps answer,
//! is canceled rather than shown as a chooser over the asker.

#[cfg(not(target_os = "linux"))]
use super::SPAWNING;
use super::{Answerer, Manifest, Registry};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// An answer to one of the shell's requests: the result (empty: canceled), or why it could not be asked.
pub type Answer = Result<String, String>;

/// What the host says of an app it supervises: what happened, for the musician, and the end of what it wrote.
#[derive(Clone, Debug)]
pub struct Report {
    pub app: String,
    pub text: String,
    /// The last 64 KiB of its stdout and stderr.
    pub details: String,
}

/// An app that opens only if the next song, prepared ahead, is let go: asked of the person, answered by `Host::let_next_go`.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub app: String,
    pub name: String,
    /// The engine's reason, after "it": what the app needs and what letting go would do.
    pub reason: String,
}

/// The most each app was measured to use, in the data folder: bytes by app ID.
const MEASURED: &str = "app-memory.json";
/// What is read of it at most, and how much more an app uses before it is written again.
const MEASURED_LIMIT: u64 = 1 << 20;
const MEASURED_STEP: u64 = 1 << 20;
/// A log past this is moved aside (`.log.1`) and begun afresh, while the app runs.
const LOG_LIMIT: u64 = 1 << 20;
/// What is kept of an app's output for its report.
const LOG_TAIL: usize = 64 * 1024;
/// The longest line taken from the engine on this connection.
const MAX_LINE: usize = 2 << 20;
/// RFC 0022's containment: crashes in a minute before an app is not started again, pings unanswered before an app
/// behind is killed, how long memory over the maximum lasts before it counts, and how often the host looks.
const RESTARTS_PER_MINUTE: usize = 3;
const BEHIND_SILENCE_MS: u64 = 10_000;
const SUSTAINED: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(100);
/// How long an update runs before its start counts as clean.
const CLEAN_START: Duration = Duration::from_secs(5);
/// RLIMIT_AS where an app has no cgroup (Linux): 4 TiB, above any runtime's reservation (see the module's Memory).
const ADDRESS_SPACE: u64 = 4 << 40;
/// The most memory of an app whose manifest names no maximum, or its reservation where that is more.
const DEFAULT_MAXIMUM: u64 = 512 << 20;
/// A plugin UI's share of the processor (cgroup v2 `cpu.max`: half a core at most), its weight against the shell's 100
/// when cores are short, and its niceness (with or without a cgroup).
const PLUGIN_UI_CPU: &str = "50000 100000";
const PLUGIN_UI_CPU_WEIGHT: &str = "50";
const PLUGIN_UI_NICE: libc::c_int = 10;
/// The most processes an app has at once, itself included.
const MOST_PROCESSES: usize = 256;
/// What an app gets of this process's environment (and the locale's LC_*): where programs, the person's folders and the
/// display are. The rest is this program's own (OSCAIRN_*) or whatever it was started with, secrets included.
const ENVIRONMENT: [&str; 25] = [
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LANGUAGE", "TZ", "TMPDIR", "WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY", "XDG_RUNTIME_DIR", "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP", "XDG_DATA_DIRS", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "DBUS_SESSION_BUS_ADDRESS", "XKB_CONFIG_ROOT", "FONTCONFIG_FILE",
    "FONTCONFIG_PATH", "SLINT_BACKEND", "SLINT_SCALE_FACTOR",
];
/// Whether an app gets this variable of this process's: what ENVIRONMENT names, but never Slint's KMS backend, by which a
/// Slint app would take the whole display from a shell that draws straight on it, on the GPU or not.
pub(crate) fn given(name: &str, value: &std::ffi::OsStr) -> bool {
    (ENVIRONMENT.contains(&name) || name.starts_with("LC_")) && !(name == "SLINT_BACKEND" && value.to_string_lossy().to_lowercase().starts_with("linuxkms"))
}
/// An app's oom_score_adj (RFC 0025): after workers of opportunistic plugins (1000), before a committed plugin's (300), the
/// shell (0) and the engine (-999). The app in front has OOM_SCORE_FRONT, after the other apps.
#[cfg(target_os = "linux")]
const OOM_SCORE: &str = "800";
#[cfg(target_os = "linux")]
const OOM_SCORE_FRONT: &str = "600";
/// Apps' requests passed on to one app at a time, unanswered: past this one is canceled. What an app answers is relayed
/// on this host's connection, so one app asked many times at once cannot crowd it (the engine refuses past each app's
/// share of it too).
const FORWARDED_PER_APP: usize = 4;

/// The watcher: the process groups it is told (`pgid`, `-pgid` when one ended) are killed when its stdin closes, which
/// happens when this process ends however it ends. Signals meant for the shell's terminal do not end it first.
const WATCHER: &str = r#"trap "" INT HUP TERM QUIT
l=
while read -r p; do
  case $p in
    -*) q=${p#-}; set -- $l; l=; for x do [ "$x" = "$q" ] || l="$l $x"; done ;;
    *) l="$l $p" ;;
  esac
done
for p in $l; do kill -9 -"$p" 2>/dev/null; done
"#;

enum Msg {
    /// From the shell: `action` with `argument` for `app`, answered through `post` with `token`.
    Ask { app: Box<Manifest>, action: String, argument: String, token: u64 },
    /// From the reader: a document, a descriptor that came with it, the connection's end (by its generation).
    Line(u64, Value),
    Fd(u64, OwnedFd),
    Closed(u64),
    /// The person's answer to an `Offer`.
    LetNextGo(String, bool),
    /// The process whose surface is in front, 0: none.
    Front(u32),
    /// From the shell: stop this app (a plugin UI no longer shown); no crash.
    Close(String),
    Stop,
}

/// Where an answer goes: to the shell, or back to the app that asked (its request's number).
#[derive(Clone, Copy, Debug)]
enum To {
    Shell(u64),
    App(u64),
}

enum Pending {
    /// The app's reservation: admitted, its connection is asked for.
    Launch(String),
    Connect(String),
    Request(To),
    /// A running app asked to come forward (OPEN): answered, with its process group, as soon as it is asked, whatever the
    /// app then says.
    Opened(To, u32),
    Fire,
    /// An update's first start told the engine: a refusal is said on stderr, never lost.
    Told(String),
}

/// The host; dropping it stops the apps it started.
pub struct Host {
    tx: Sender<Msg>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Host {
    /// A host for the engine at `socket`: apps keep their data and logs in `data`, and `registry` says who answers
    /// an app's request (read again for each, so a choice made meanwhile holds).
    pub fn start(
        socket: PathBuf,
        data: Option<PathBuf>,
        registry: impl Fn() -> Registry + Send + 'static,
        post: impl Fn(u64, Answer) + Send + 'static,
        report: impl Fn(Report) + Send + 'static,
        offer: impl Fn(Offer) + Send + 'static,
    ) -> Host {
        let (tx, rx) = channel();
        let me = tx.clone();
        let thread = std::thread::Builder::new()
            .name("apps-host".into())
            .spawn(move || {
                Worker {
                    socket,
                    measured: data.as_deref().map(measured).unwrap_or_default(),
                    data,
                    registry: Box::new(registry),
                    post: Box::new(post),
                    report: Box::new(report),
                    offer: Box::new(offer),
                    offered: HashSet::new(),
                    tx: me,
                    stream: None,
                    generation: 0,
                    next: 0,
                    pending: HashMap::new(),
                    out: HashMap::new(),
                    forwarded: HashMap::new(),
                    fds: VecDeque::new(),
                    waiting: HashMap::new(),
                    starting: HashMap::new(),
                    children: HashMap::new(),
                    crashes: HashMap::new(),
                    rolled_back: HashMap::new(),
                    watcher: None,
                    cgroups: std::env::var_os("OSCAIRN_CGROUP").filter(|c| !c.is_empty()).map(PathBuf::from),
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

    /// The answer to an `Offer` for `app`: yes asks the engine again, letting the next song go; no cancels what was asked.
    pub fn let_next_go(&self, app: &str, yes: bool) {
        let _ = self.tx.send(Msg::LetNextGo(app.into(), yes));
    }

    /// Stops `app` (a plugin UI whose page closed): its group is killed, which is no crash and is not reported.
    pub fn close(&self, app: &str) {
        let _ = self.tx.send(Msg::Close(app.into()));
    }

    /// The app that process `pid` belongs to is in front (0, or no app's: none is).
    pub fn front(&self, pid: u32) {
        let _ = self.tx.send(Msg::Front(pid));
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
    report: Box<dyn Fn(Report) + Send>,
    offer: Box<dyn Fn(Offer) + Send>,
    /// The apps in `starting` whose offer has no answer yet.
    offered: HashSet<String>,
    /// The most each app was measured to use past its manifest's reservation, bytes (MEASURED).
    measured: BTreeMap<String, u64>,
    tx: Sender<Msg>,
    /// The connection to the engine and its generation (a reader's lines from an older one are let go).
    stream: Option<UnixStream>,
    generation: u64,
    next: u64,
    pending: HashMap<u64, Pending>,
    /// The engine's request numbers out to apps, and where each answer goes.
    out: HashMap<u64, To>,
    /// Apps' requests passed on (the engine's number for the asker's request), by the app each went to.
    forwarded: HashMap<u64, String>,
    /// Descriptors received, for the apps.connect replies they rode on (one connection asked for at a time).
    fds: VecDeque<OwnedFd>,
    /// Requests waiting for their app to start.
    waiting: HashMap<String, Vec<(String, String, To)>>,
    /// The apps whose reservation or connection is asked for, to start when it comes.
    starting: HashMap<String, Manifest>,
    children: HashMap<String, Proc>,
    /// When each app crashed, within the last minute.
    crashes: HashMap<String, VecDeque<Instant>>,
    /// The updates rolled back, by app: the version, and how many times.
    rolled_back: HashMap<String, (String, u32)>,
    /// The watcher's stdin (see WATCHER), and the watcher.
    watcher: Option<(ChildStdin, Child)>,
    /// OSCAIRN_CGROUP: the delegated cgroup v2 subtree apps' cgroups are made in (Linux).
    cgroups: Option<PathBuf>,
}

/// An app's process, as supervised.
struct Proc {
    child: Child,
    name: String,
    /// What it reserved, bytes.
    reserve: u64,
    /// The engine's number for the connection it was started with (`apps.connect`'s `connection`).
    connection: Option<u64>,
    /// The most memory it may use, bytes (`maximum`).
    maximum: u64,
    /// Its memory as read over the last few seconds: when, and bytes.
    readings: VecDeque<(Instant, u64)>,
    /// Why the host stopped it, said as its crash.
    why: Option<String>,
    /// The engine let it go to make room: its request to close it, answered when it has ended.
    letting_go: Option<u64>,
    /// The end of its output, and the reader's end (a message when it has read all).
    tail: Arc<Mutex<Vec<u8>>>,
    read_all: Receiver<()>,
    cgroup: Option<PathBuf>,
    /// It grew past its reservation, counted by the kernel (see `tripped`).
    past: bool,
    /// An update on trial: its version, and when it started.
    trial: Option<(String, Instant)>,
    /// The file whose going means its package went (an app's `app.json`, a plugin UI's program): it is then stopped.
    marker: PathBuf,
    /// A plugin UI (`Manifest::node`).
    plugin_ui: bool,
    /// The shell closed it: its end is no crash.
    closed: bool,
}

impl Worker {
    fn run(mut self, rx: Receiver<Msg>) {
        let mut looked = Instant::now();
        loop {
            let msg = match rx.recv_timeout(TICK) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if looked.elapsed() >= TICK {
                looked = Instant::now();
                self.look();
            }
            let Some(msg) = msg else { continue };
            match msg {
                Msg::Stop => break,
                Msg::Ask { app, action, argument, token } => self.ask(*app, action, argument, To::Shell(token)),
                Msg::LetNextGo(app, yes) => self.let_next_go(&app, yes),
                Msg::Front(pid) => self.front(pid),
                Msg::Close(app) => self.close(&app),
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
        let stream = super::connect(&self.socket).map_err(|e| format!("cannot connect to the engine: {e}"))?;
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
        self.reap();
        self.children.contains_key(app)
    }

    /// More than RESTARTS_PER_MINUTE crashes in the last minute.
    fn gave_up(&mut self, app: &str) -> bool {
        let Some(times) = self.crashes.get_mut(app) else { return false };
        while times.front().is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
            times.pop_front();
        }
        times.len() > RESTARTS_PER_MINUTE
    }

    fn ask(&mut self, app: Manifest, action: String, argument: String, to: To) {
        if self.running(&app.id) {
            if let Some(p) = self.children.get(&app.id).filter(|p| p.plugin_ui) {
                let group = p.child.id().to_string();
                return self.answer(to, Ok(group)); // a plugin UI answers no requests: its window is shown
            }
            return self.request(&app.id, action, argument, to);
        }
        if self.gave_up(&app.id) && !self.waiting.contains_key(&app.id) {
            return self.answer(to, Err(format!("{} stopped {} times in a minute and stays closed for now", app.name, RESTARTS_PER_MINUTE + 1)));
        }
        let first = !self.waiting.contains_key(&app.id);
        self.waiting.entry(app.id.clone()).or_default().push((action, argument, to));
        if !first {
            return;
        }
        // Looked at again, not only as the manifest was read: a link may have come since.
        if app.executable.as_ref().and_then(|e| super::inside(&app.folder, e.strip_prefix(&app.folder).ok()?.to_str()?)).is_none_or(|e| !e.is_file()) {
            return self.fail_waiting(&app.id, &format!("{} has no build for this computer", app.name));
        }
        self.children.remove(&app.id);
        let id = app.id.clone();
        self.starting.insert(id.clone(), app);
        self.launch(&id, false);
    }

    /// What `app` reserves, bytes: its manifest's reservation, or the most it was measured to use where that is more, up to
    /// its maximum.
    fn reservation(&self, app: &Manifest) -> u64 {
        let measured = self.measured.get(&app.id).copied().unwrap_or(0);
        app.reserve.saturating_mul(1 << 20).max(measured.min(maximum(app)))
    }

    /// Asks the engine to admit an app that is starting; `drop_next`: letting go of the next song if that is what it takes.
    fn launch(&mut self, app: &str, drop_next: bool) {
        let Some(manifest) = self.starting.get(app) else { return };
        let mut params = json!({"app": app, "reserve": self.reservation(manifest)});
        if drop_next {
            params["dropNext"] = json!(true);
        }
        if let Err(e) = self.send("memory.launch", params, Pending::Launch(app.into())) {
            self.fail_waiting(app, &e);
        }
    }

    /// The person's answer on letting the next song go for `app`; one no longer waited for (the engine went) is nothing.
    fn let_next_go(&mut self, app: &str, yes: bool) {
        if !self.offered.remove(app) {
            return;
        }
        if yes {
            return self.launch(app, true);
        }
        self.starting.remove(app);
        for (action, _, to) in self.waiting.remove(app).unwrap_or_default() {
            // Their choice: canceled, no fault.
            self.answer(to, Ok(if action == super::OPEN { super::CANCELED.into() } else { String::new() }));
        }
    }

    /// The engine's answer on `app`'s reservation: admitted, its connection is asked for.
    fn launched(&mut self, app: &str, error: Option<String>, result: &Value) {
        let Some(manifest) = self.starting.get(app) else { return };
        if error.is_none() && result["admitted"] != true && result["offerNext"] == true {
            let offer = Offer { app: app.into(), name: manifest.name.clone(), reason: result["reason"].as_str().unwrap_or_default().into() };
            self.offered.insert(app.into());
            return (self.offer)(offer);
        }
        if error.is_some() || result["admitted"] != true {
            let why = error.unwrap_or_else(|| format!("it {}", result["reason"].as_str().unwrap_or("was refused by the engine")));
            let text = format!("{} did not open: {why}", manifest.name);
            return self.fail_waiting(app, &text);
        }
        let mut params = json!({"app": app, "permissions": manifest.permissions});
        if let Some(node) = manifest.node {
            params["node"] = json!(node);
            if !manifest.inputs.is_empty() {
                params["inputs"] = json!(manifest.inputs);
            }
        }
        if let Err(e) = self.send("apps.connect", params, Pending::Connect(app.into())) {
            self.fail_waiting(app, &e);
        }
    }

    /// An app admitted that did not start: its reservation is let go.
    /// The shell's `close`: a running app's group killed, its end no crash; one still starting is let go, its reservation
    /// with it (the engine reads this after its launch), and a connection that comes for it after is closed (`line`).
    fn close(&mut self, app: &str) {
        if let Some(p) = self.children.get_mut(app) {
            p.closed = true;
            return kill_group(&p.child, libc::SIGKILL);
        }
        self.offered.remove(app);
        if self.starting.remove(app).is_some() {
            for (_, _, to) in self.waiting.remove(app).unwrap_or_default() {
                self.answer(to, Ok(super::CANCELED.into()));
            }
            let _ = self.send("memory.closed", json!({"app": app}), Pending::Fire);
        }
    }

    fn not_started(&mut self, app: &str, why: &str) {
        self.fail_waiting(app, why);
        let _ = self.send("memory.closed", json!({"app": app}), Pending::Fire);
    }

    fn request(&mut self, app: &str, action: String, argument: String, to: To) {
        let pending = match self.children.get(app) {
            Some(p) if action == super::OPEN => Pending::Opened(to, p.child.id()),
            _ => Pending::Request(to),
        };
        if let Err(e) = self.send("apps.request", json!({"app": app, "action": action, "argument": argument}), pending) {
            self.answer(to, Err(e));
        }
    }

    fn answer(&mut self, to: To, answer: Answer) {
        match to {
            To::Shell(token) => (self.post)(token, answer),
            // A request that cannot be passed on is a cancel to the app that asked.
            To::App(request) => {
                self.forwarded.remove(&request);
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
                "apps.status" => self.status(p),
                _ => {}
            }
            return;
        }
        let Some(pending) = doc["id"].as_u64().and_then(|id| self.pending.remove(&id)) else { return };
        let error = doc["error"]["message"].as_str().map(String::from).or_else(|| doc.get("error").map(|e| e.to_string()));
        match pending {
            Pending::Fire => {}
            Pending::Told(what) => {
                if let Some(e) = error {
                    eprintln!("oscairn-ui: the engine refused {what}: {e}");
                }
            }
            Pending::Request(to) => match (error, doc["result"]["request"].as_u64()) {
                (None, Some(n)) => {
                    self.out.insert(n, to);
                }
                (e, _) => self.answer(to, Err(e.unwrap_or_else(|| "the engine's answer has no request".into()))),
            },
            Pending::Opened(to, group) => self.answer(to, error.map_or(Ok(group.to_string()), Err)),
            Pending::Launch(app) => self.launched(&app, error, &doc["result"]),
            Pending::Connect(app) => {
                // Only a reply that made a connection carries one: a refusal takes none, so the next app's is not
                // paired with this reply.
                let fd = if error.is_none() { self.fds.pop_front() } else { None };
                let Some(manifest) = self.starting.remove(&app) else { return };
                match (error, fd) {
                    (Some(e), _) => self.not_started(&app, &format!("the engine made no connection for {}: {e}", manifest.name)),
                    (None, None) => self.not_started(&app, "the engine's connection for the app did not come"),
                    (None, Some(fd)) => match self.spawn(&manifest, fd) {
                        Ok(mut proc) => {
                            proc.connection = doc["result"]["connection"].as_u64();
                            let group = proc.child.id();
                            self.children.insert(app.clone(), proc);
                            for (action, argument, to) in self.waiting.remove(&app).unwrap_or_default() {
                                if action == super::OPEN {
                                    self.answer(to, Ok(group.to_string())); // started: it opens its own window
                                    continue;
                                }
                                self.request(&app, action, argument, to);
                            }
                        }
                        Err(e) => self.not_started(&app, &format!("{} did not start: {e}", manifest.name)),
                    },
                }
            }
        }
    }

    /// An app asks its host: the app chosen for the action answers, if it is another app's process.
    fn requested(&mut self, p: &Value) {
        let Some(request) = p["request"].as_u64() else { return };
        let (asker, action, argument) = (p["app"].as_str().unwrap_or_default(), p["action"].as_str().unwrap_or_default(), p["argument"].as_str().unwrap_or_default());
        // The engine's own (no asker): an app let go to make room.
        if asker.is_empty() && matches!(action, "app.close" | "app.kill") {
            return self.let_go(request, argument, if action == "app.kill" { libc::SIGKILL } else { libc::SIGTERM });
        }
        let registry = (self.registry)();
        let target = match registry.answerer(action) {
            Answerer::One(o) if !o.built_in && o.app != asker => registry.app(&o.app).cloned(),
            _ => None,
        };
        match target {
            Some(app) if self.forwarded.values().filter(|a| **a == app.id).count() < FORWARDED_PER_APP => {
                self.forwarded.insert(request, app.id.clone());
                self.ask(app, action.into(), argument.into(), To::App(request))
            }
            _ => self.answer(To::App(request), Ok(String::new())),
        }
    }

    /// RFC 0025's out-of-memory order among apps: the group `pid` is in goes after the others.
    fn front(&mut self, pid: u32) {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: only asks a process's group. Of pid 0 it is this process's own, no app's.
            let front = unsafe { libc::getpgid(pid as libc::pid_t) };
            for p in self.children.values().filter(|p| !exited(&p.child)) {
                let score = if p.child.id() as libc::pid_t == front { OOM_SCORE_FRONT } else { OOM_SCORE };
                for member in group(p.child.id()) {
                    let _ = std::fs::write(format!("/proc/{member}/oom_score_adj"), score); // one that ended meanwhile
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = pid;
    }

    /// Stops `app` with `signal` for the engine's `request`, answered when it has ended (`ended`), now if it is not running.
    fn let_go(&mut self, request: u64, app: &str, signal: libc::c_int) {
        self.reap();
        match self.children.get_mut(app) {
            Some(p) => {
                p.letting_go = Some(request);
                kill_group(&p.child, signal);
            }
            None => self.answer(To::App(request), Ok(String::new())),
        }
    }

    /// The engine's connection is gone: everything out is answered as failed, and the next request connects again.
    /// The apps it started are stopped: the engine knows them as this connection's, so neither their requests nor the
    /// host's reach them again, and their silence would go unseen (the engine may close it with them still running, as
    /// it does a client whose queue is full). They are started again when next asked.
    fn lost(&mut self, why: &str) {
        self.stop_apps();
        self.stream = None;
        self.fds.clear();
        self.forwarded.clear();
        let pending: Vec<Pending> = self.pending.drain().map(|(_, p)| p).collect();
        let out: Vec<To> = self.out.drain().map(|(_, t)| t).collect();
        for p in pending {
            if let Pending::Request(To::Shell(t)) | Pending::Opened(To::Shell(t), _) = p {
                (self.post)(t, Err(why.into()));
            }
        }
        // The apps not started yet, whatever they wait for: the engine, or the person's answer to an offer.
        self.starting.clear();
        self.offered.clear();
        for (_, _, to) in std::mem::take(&mut self.waiting).into_values().flatten() {
            if let To::Shell(t) = to {
                (self.post)(t, Err(why.into()));
            }
        }
        for to in out {
            if let To::Shell(t) = to {
                (self.post)(t, Err(why.into()));
            }
        }
    }

    fn spawn(&mut self, app: &Manifest, fd: OwnedFd) -> Result<Proc, String> {
        let exe = app.executable.clone().ok_or("no build")?;
        let plugin_ui = app.node.is_some();
        let data = self.data.as_ref().filter(|_| !plugin_ui).map(|d| d.join("AppData").join(&app.id));
        let log = self.data.as_ref().map(|d| d.join("Logs/apps").join(format!("{}.log", app.id)));
        let mut command = Command::new(&exe);
        command.env_clear().envs(std::env::vars_os().filter(|(k, v)| k.to_str().is_some_and(|k| given(k, v))));
        command.current_dir(&app.folder).stdin(Stdio::null()).env("OSCAIRN_CONTROL_FD", "3").process_group(0);
        if let Some(node) = app.node {
            command.env("OSCAIRN_PLUGIN_NODE", node.to_string());
            if !app.inputs.is_empty() {
                command.env("OSCAIRN_PERFORMANCE_INPUTS", app.inputs.join(","));
            }
        }
        if cfg!(target_os = "macos") {
            command.env("MallocLargeCache", "0"); // malloc gives freed blocks back, or a past peak counts as its use (#36)
        }
        if let Some(data) = &data {
            std::fs::create_dir_all(data).map_err(|e| format!("its data folder: {e}"))?;
            command.env("OSCAIRN_APP_DATA", data);
        }
        // Its stdout and stderr: one pipe, read here (made under the lock, so no other spawn inherits an end).
        let (reader, writer) = crate::logs::pipe().map_err(|e| e.to_string())?;
        command.stdout(writer.try_clone().map_err(|e| e.to_string())?).stderr(writer);
        let raw: RawFd = fd.as_raw_fd();
        let reserve = self.reservation(app);
        // Its cgroup, made before it starts: with one, the kernel holds its memory and no RLIMIT_AS is set.
        let cgroup = self.cgroups.as_deref().and_then(|root| cgroup(root, &app.id, reserve, maximum(app), plugin_ui));
        #[cfg(target_os = "linux")]
        let ruleset = if plugin_ui { super::plugin_ui::sandbox::ruleset() } else { None };
        #[cfg(target_os = "linux")]
        if plugin_ui && ruleset.is_none() {
            eprintln!("oscairn-ui: {} runs without a file sandbox: this kernel has no Landlock", app.name);
        }
        #[cfg(target_os = "linux")]
        let sandbox = ruleset.as_ref().map(|r| r.as_raw_fd());
        let address_space: u64 = if cfg!(target_os = "linux") && cgroup.is_none() { ADDRESS_SPACE } else { 0 };
        // SAFETY: between fork and exec only async-signal-safe calls: dup2, fcntl, close_range, open, write, close, setrlimit,
        // setpriority, prctl and Landlock's syscall on this process.
        unsafe {
            command.pre_exec(move || {
                // RFC 0025's out-of-memory order, which what it starts inherits. Write before Landlock enters
                // because the sandbox blocks writes outside /dev/shm and /dev/null. Raising it needs no privilege.
                #[cfg(target_os = "linux")]
                {
                    let file = libc::open(c"/proc/self/oom_score_adj".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
                    if file >= 0 {
                        libc::write(file, OOM_SCORE.as_ptr().cast(), OOM_SCORE.len());
                        libc::close(file);
                    }
                }
                // Before the descriptors are closed: the ruleset is one.
                #[cfg(target_os = "linux")]
                if let Some(ruleset) = sandbox {
                    super::plugin_ui::sandbox::enter(ruleset)?;
                }
                if plugin_ui && libc::setpriority(libc::PRIO_PROCESS as _, 0, PLUGIN_UI_NICE) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if raw == 3 {
                    // dup2 onto itself would leave close-on-exec set.
                    if libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                } else if libc::dup2(raw, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                keep_descriptors();
                if address_space != 0 {
                    let cap = libc::rlimit { rlim_cur: address_space as _, rlim_max: address_space as _ };
                    if libc::setrlimit(libc::RLIMIT_AS, &cap) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let child = self.watch().and_then(|_| super::spawn(&mut command).map_err(|e| e.to_string()));
        drop(command); // its copies of the pipe's write end go: the reader sees the end when the app's do
        drop(fd); // the app holds its end now; this process's copy goes
        #[cfg(target_os = "linux")]
        drop(ruleset);
        if let (Err(_), Some(c)) = (&child, &cgroup) {
            let _ = std::fs::remove_dir(c);
        }
        let child = child?;
        let pid = child.id();
        if let Some((stdin, _)) = &mut self.watcher {
            let _ = writeln!(stdin, "{pid}");
        }
        let cgroup = cgroup.and_then(|c| join_cgroup(c, &app.id, pid));
        let tail = Arc::new(Mutex::new(Vec::new()));
        let (done, read_all) = channel();
        let shared = tail.clone();
        std::thread::Builder::new()
            .name("apps-host-output".into())
            .spawn(move || {
                keep_output(reader, log.as_deref(), &shared);
                let _ = done.send(());
            })
            .map_err(|e| e.to_string())?;
        let trial = app.trial.then(|| (app.version.clone(), Instant::now()));
        let marker = if plugin_ui { exe } else { app.folder.join("app.json") };
        Ok(Proc { child, name: app.name.clone(), reserve, connection: None, maximum: maximum(app), readings: VecDeque::new(), why: None, letting_go: None, tail, read_all, cgroup, past: false, trial, marker, plugin_ui, closed: false })
    }

    /// The watcher, started with the first app (see WATCHER): no app may run without it.
    fn watch(&mut self) -> Result<(), String> {
        if self.watcher.as_mut().is_some_and(|(_, w)| matches!(w.try_wait(), Ok(None))) {
            return Ok(());
        }
        let mut command = Command::new("/bin/sh");
        // A group of its own: a signal to the shell's group (a terminal's, a `kill -- -pgid`) must not end it with the shell.
        command.arg("-c").arg(WATCHER).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        let mut watcher = super::spawn(&mut command).map_err(|e| format!("its watcher did not start: {e}"))?;
        let mut stdin = watcher.stdin.take().ok_or("its watcher has no pipe")?;
        // A watcher started again (the last one ended) is told the apps still running.
        for p in self.children.values() {
            let _ = writeln!(stdin, "{}", p.child.id());
        }
        self.watcher = Some((stdin, watcher));
        Ok(())
    }

    /// Every 100 ms: apps that ended, updates that have started cleanly, and each one's memory.
    fn look(&mut self) {
        self.reap();
        let clean: Vec<(String, String)> = self
            .children
            .iter_mut()
            .filter(|(_, p)| p.why.is_none() && p.trial.as_ref().is_some_and(|t| t.1.elapsed() >= CLEAN_START))
            .filter_map(|(id, p)| p.trial.take().map(|t| (id.clone(), t.0)))
            .collect();
        for (app, version) in clean {
            let _ = self.send("apps.started", json!({"app": &app, "version": &version}), Pending::Told(format!("{app} {version} as started")));
        }
        for p in self.children.values_mut().filter(|p| p.why.is_none() && !p.marker.is_file()) {
            p.why = Some("was removed while it ran and was stopped".into());
            kill_group(&p.child, libc::SIGKILL);
        }
        let now = Instant::now();
        let mut grown = false;
        for (id, p) in &mut self.children {
            if p.why.is_some() {
                continue;
            }
            if let Some(c) = p.cgroup.as_deref().filter(|_| !p.past) {
                p.past = tripped(c);
            }
            let processes = group(p.child.id());
            if processes.len() > MOST_PROCESSES {
                p.why = Some(format!("started more than {MOST_PROCESSES} processes and was stopped"));
                kill_group(&p.child, libc::SIGKILL);
                continue;
            }
            p.readings.push_back((now, processes.into_iter().map(footprint).sum()));
            while p.readings.len() > 1 && now.duration_since(p.readings[1].0) >= SUSTAINED {
                p.readings.pop_front();
            }
            // What it used throughout the last SUSTAINED (the least read), once it has run that long: a shorter spike,
            // such as a window's graphics drawn afresh, is not its use.
            let held = now.duration_since(p.readings[0].0) >= SUSTAINED;
            let used = if held { p.readings.iter().map(|r| r.1).min().unwrap_or(0) } else { 0 };
            let known = self.measured.get(id).copied().unwrap_or(0);
            if !p.plugin_ui && used > p.reserve && used >= known.saturating_add(MEASURED_STEP) {
                eprintln!("oscairn-ui: {id} uses {} MiB, past the {} it reserved; it reserves that from its next start", used >> 20, p.reserve >> 20);
                self.measured.insert(id.clone(), used);
                grown = true;
            }
            if used > p.maximum {
                p.why = Some(format!("used more than its {} MB of memory and was stopped", p.maximum >> 20));
                kill_group(&p.child, libc::SIGKILL);
            }
        }
        if let (true, Some(data)) = (grown, &self.data) {
            if let Err(e) = crate::settings_look::write_atomic(&data.join(MEASURED), &json!(self.measured).to_string()) {
                eprintln!("oscairn-ui: {MEASURED} is not written: {e}"); // measured again next time
            }
        }
    }

    /// `apps.status`: an app whose pings went unanswered too long is killed (none is in front yet: see the shortcut).
    /// Only its own connection's silence counts: an earlier run's, still open in the engine, is not this run's.
    fn status(&mut self, p: &Value) {
        for entry in p["apps"].as_array().into_iter().flatten() {
            let (Some(app), Some(silent)) = (entry["app"].as_str(), entry["silent"].as_u64()) else { continue };
            let connection = entry["connection"].as_u64();
            if let Some(p) = self.children.get_mut(app).filter(|p| p.why.is_none() && silent >= BEHIND_SILENCE_MS && connection.is_some() && p.connection == connection) {
                p.why = Some("was not responding and was stopped".into());
                kill_group(&p.child, libc::SIGKILL);
            }
        }
    }

    /// The apps that ended: each said, as a crash unless it exited 0 of itself.
    fn reap(&mut self) {
        let ended: Vec<String> = self.children.iter().filter(|(_, p)| exited(&p.child)).map(|(id, _)| id.clone()).collect();
        for id in ended {
            let Some(mut p) = self.children.remove(&id) else { continue };
            kill_group(&p.child, libc::SIGKILL); // what it started ends with it
            self.forget(&p); // before its ID is free to be another's
            let status = p.child.wait().ok();
            self.ended(&id, &mut p, status);
        }
    }

    /// The watcher lets `p`'s group go. Told before `p` is reaped: once it is, its ID may be another process's, and the
    /// watcher reads every line before the pipe's end, so it never kills a group of that ID.
    fn forget(&mut self, p: &Proc) {
        if let Some((stdin, _)) = &mut self.watcher {
            let _ = writeln!(stdin, "-{}", p.child.id());
        }
    }

    /// `p` has ended (status None: the shell stopped it): what it left goes, and a crash is counted and reported.
    fn ended(&mut self, id: &str, p: &mut Proc, status: Option<std::process::ExitStatus>) {
        if let Some(c) = p.cgroup.take() {
            let _ = std::fs::remove_dir(c);
        }
        let Some(status) = status else { return };
        let _ = self.send("memory.closed", json!({"app": id}), Pending::Fire);
        if let Some(request) = p.letting_go {
            // Stopped to make room: no crash, and an update on trial stays on trial.
            return self.answer(To::App(request), Ok(String::new()));
        }
        if p.closed {
            return;
        }
        let crashed = p.why.is_some() || status.code() != Some(0);
        let rolled_back = p.trial.take().and_then(|(version, _)| {
            let method = if crashed { "apps.failed" } else { "apps.started" };
            let told = self.send(method, json!({"app": id, "version": &version}), Pending::Told(format!("{id} {version} as {}", if crashed { "failed" } else { "started" }))).is_ok();
            (told && crashed).then(|| {
                let entry = self.rolled_back.entry(id.into()).or_insert_with(|| (version.clone(), 0));
                if entry.0 != version {
                    *entry = (version, 0);
                }
                entry.1 += 1;
                entry.1
            })
        });
        let why = match (&p.why, status.code(), status.signal()) {
            (Some(why), ..) => why.clone(),
            (None, Some(0), _) => return, // closed by itself: no crash
            (None, Some(code), _) => format!("stopped (exit {code})"),
            (None, None, signal) => format!("stopped (signal {})", signal.unwrap_or(0)),
        };
        let _ = p.read_all.recv_timeout(Duration::from_millis(500)); // its last words, for the report
        self.crashes.entry(id.into()).or_default().push_back(Instant::now());
        let mut text = if self.gave_up(id) { format!("{} {why} again and stays closed.", p.name) } else { format!("{} {why}.", p.name) };
        match rolled_back {
            Some(1) => text += " Its update did not start, so the version before it is back.",
            Some(_) => text += " Its update failed to start again, so the version before it stays.",
            None => {}
        }
        let details = String::from_utf8_lossy(&p.tail.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
        eprintln!("oscairn-ui: {text}");
        (self.report)(Report { app: id.into(), text, details });
    }

    /// The apps started are asked to stop (SIGTERM to each one's group), and killed if still there after a second.
    fn stop_apps(&mut self) {
        for p in self.children.values() {
            kill_group(&p.child, libc::SIGTERM);
        }
        let until = Instant::now() + Duration::from_secs(1);
        let ids: Vec<String> = self.children.keys().cloned().collect();
        for id in ids {
            let Some(mut p) = self.children.remove(&id) else { continue };
            while !exited(&p.child) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            kill_group(&p.child, libc::SIGKILL);
            self.forget(&p);
            let _ = p.child.wait();
            self.ended(&id, &mut p, None);
        }
        if let Some((stdin, mut watcher)) = self.watcher.take() {
            drop(stdin); // it ends, with nothing left to kill
            let _ = watcher.wait();
        }
    }
}

/// The most memory `app` may use, bytes: its manifest's, else DEFAULT_MAXIMUM.
fn maximum(app: &Manifest) -> u64 {
    match app.maximum {
        0 => DEFAULT_MAXIMUM.max(app.reserve.saturating_mul(1 << 20)),
        declared => declared.saturating_mul(1 << 20),
    }
}

/// In an app about to be run: every descriptor past its connection (3) closes as its program starts. Marked, not closed: one is
/// the pipe std tells a failed start on.
fn keep_descriptors() {
    #[cfg(target_os = "linux")]
    // SAFETY: a system call on this process's own descriptors, async-signal-safe.
    if unsafe { libc::syscall(libc::SYS_close_range, 4u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) } == 0 {
        return;
    }
    // macOS, and Linux before 5.11. shortcut: up to 65536, as the limit may be a billion; the lowest free number is always
    // the one given, so more would have to be open at once.
    for fd in 4..65536 {
        // SAFETY: marks a descriptor; one not open is an error, which is no matter.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

/// A signal to the process group `child` leads (its own, from process_group(0)). Only before it is reaped: until then
/// its ID is still its group's.
fn kill_group(child: &Child, signal: libc::c_int) {
    // SAFETY: a signal to the group of a child of this process not yet reaped.
    unsafe { libc::kill(-(child.id() as libc::pid_t), signal) };
}

/// Whether `child` has ended, without reaping it (so its ID stays its group's for kill_group).
fn exited(child: &Child) -> bool {
    // SAFETY: plain data, filled by waitid for a child of this process; WNOWAIT leaves it to be reaped.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) == 0 && info.si_pid() != 0
    }
}

/// What the process uses of the machine's memory now, in bytes (its footprint on macOS; its resident set and what of it is
/// in swap on Linux), 0 when it cannot be read.
pub(crate) fn footprint(pid: u32) -> u64 {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: plain data, filled by the call for a process of this user's.
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        let r = unsafe { libc::proc_pid_rusage(pid as libc::c_int, libc::RUSAGE_INFO_V4, (&mut info as *mut libc::rusage_info_v4).cast()) };
        if r == 0 {
            info.ri_phys_footprint
        } else {
            0
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        resident_and_swapped(&std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default())
    }
}

/// The bytes in memory and in swap by a process's /proc status (its VmRSS and VmSwap, in kB).
#[cfg(any(test, not(target_os = "macos")))]
fn resident_and_swapped(status: &str) -> u64 {
    let kb = |l: &str| l.strip_prefix("VmRSS:").or_else(|| l.strip_prefix("VmSwap:"))?.trim().strip_suffix(" kB")?.parse::<u64>().ok();
    status.lines().filter_map(kb).sum::<u64>() << 10
}

/// The processes of the group `pgid` (an app and what it started), as many as MOST_PROCESSES and one more.
fn group(pgid: u32) -> Vec<u32> {
    #[cfg(target_os = "macos")]
    {
        let mut pids = [0 as libc::pid_t; MOST_PROCESSES + 1];
        // SAFETY: the buffer and its length in bytes, live for the call.
        let n = unsafe { libc::proc_listpgrppids(pgid as libc::pid_t, pids.as_mut_ptr().cast(), std::mem::size_of_val(&pids) as libc::c_int) };
        pids[..n.clamp(0, pids.len() as libc::c_int) as usize].iter().map(|&p| p as u32).collect()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let Ok(dir) = std::fs::read_dir("/proc") else { return vec![pgid] };
        dir.filter_map(Result::ok)
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .filter(|&pid| {
                // stat: pid (comm) state ppid pgrp ...; comm may hold spaces and parentheses, so read after the last ')'.
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(2)?.parse::<u32>().ok()) == Some(pgid)
            })
            .take(MOST_PROCESSES + 1)
            .collect()
    }
}

/// RFC 0025, Linux: this process into `shell/` of the delegated subtree (OSCAIRN_CGROUP), before it allocates much or
/// starts an app: a cgroup v2 whose children have limits holds no process itself.
#[cfg(target_os = "linux")]
pub(crate) fn join_shell_cgroup() {
    let Some(shell) = shell_cgroup() else { return };
    let _ = std::fs::create_dir_all(&shell);
    if let Err(e) = std::fs::write(shell.join("cgroup.procs"), std::process::id().to_string()) {
        eprintln!("oscairn-ui: not in its cgroup {}: {e}", shell.display());
    } else if let Some(root) = shell.parent() {
        let _ = std::fs::write(root.join("cgroup.subtree_control"), "+memory"); // its memory.low, before any app's cgroup
    }
}

#[cfg(target_os = "linux")]
fn shell_cgroup() -> Option<PathBuf> {
    std::env::var_os("OSCAIRN_CGROUP").filter(|c| !c.is_empty()).map(|c| PathBuf::from(c).join("shell"))
}

/// The shell's `memory.low`: its share, as `memory.shell` tells the engine.
#[cfg(target_os = "linux")]
pub(crate) fn protect_shell(bytes: u64) {
    if let Some(shell) = shell_cgroup() {
        let _ = std::fs::write(shell.join("memory.low"), bytes.to_string());
    }
}

/// What MEASURED in `data` holds: nothing where it is missing, too large or not such a file, and only its whole numbers.
fn measured(data: &Path) -> BTreeMap<String, u64> {
    let mut text = String::new();
    let read = std::fs::File::open(data.join(MEASURED)).and_then(|f| f.take(MEASURED_LIMIT).read_to_string(&mut text));
    let doc: Value = read.ok().and_then(|_| serde_json::from_str(&text).ok()).unwrap_or_default();
    doc.as_object().into_iter().flatten().filter_map(|(app, v)| Some((app.clone(), v.as_u64()?))).collect()
}

/// RFC 0025, Linux: the app's cgroup `apps/<app>` under the delegated subtree `root`, holding `memory.min` at its
/// reservation, `memory.high` there too (see `tripped`), `memory.max` and `memory.swap.max` at its maximum (bytes; 0:
/// none), and `pids.max`, made before the app starts (join_cgroup puts it in). None where it cannot be made.
fn cgroup(root: &Path, app: &str, reserve: u64, maximum: u64, plugin_ui: bool) -> Option<PathBuf> {
    let put = |file: PathBuf, text: &str| std::fs::write(file, text).is_ok();
    let apps = root.join("apps");
    let cgroup = apps.join(app);
    let _ = std::fs::create_dir_all(&cgroup);
    // Asked for apart from the memory's: a kernel without it still holds the memory, and the host counts processes itself.
    put(root.join("cgroup.subtree_control"), "+pids");
    put(apps.join("cgroup.subtree_control"), "+pids");
    if plugin_ui {
        // Its processor budget, where the cpu controller is delegated too; without, its niceness alone holds it back.
        put(root.join("cgroup.subtree_control"), "+cpu");
        put(apps.join("cgroup.subtree_control"), "+cpu");
    }
    if !put(root.join("cgroup.subtree_control"), "+memory") || !put(apps.join("cgroup.subtree_control"), "+memory") {
        eprintln!("oscairn-ui: OSCAIRN_CGROUP {} is not a delegated cgroup v2 subtree; apps have no cgroups", root.display());
        return None;
    }
    put(apps.join("memory.min"), "max"); // an app's own counts only as far as its parents' (the subtree's is its maker's)
    put(cgroup.join("memory.min"), &reserve.to_string());
    let or_none = |bytes: u64| if bytes != 0 { bytes.to_string() } else { "max".into() };
    put(cgroup.join("memory.high"), &or_none(reserve));
    put(cgroup.join("memory.max"), &or_none(maximum));
    put(cgroup.join("pids.max"), &MOST_PROCESSES.to_string());
    put(cgroup.join("memory.swap.max"), &or_none(maximum)); // absent without swap accounting; the host counts both together
    if plugin_ui {
        put(cgroup.join("cpu.max"), PLUGIN_UI_CPU);
        put(cgroup.join("cpu.weight"), PLUGIN_UI_CPU_WEIGHT);
    }
    Some(cgroup)
}

/// Whether the app in `cgroup` grew past its `memory.high`, its reservation. The kernel counted it (`high` in
/// `memory.events`, which the engine polls in the subtree); the limit is then lifted, or the kernel would stall the app
/// for as long as it used what it may, up to its maximum, and those stalls would read as the system short of memory.
/// shortcut: counted once a run; what it grows after that, the engine hears of by memory pressure alone.
fn tripped(cgroup: &Path) -> bool {
    let events = std::fs::read_to_string(cgroup.join("memory.events")).unwrap_or_default();
    let past = events.lines().any(|l| l.strip_prefix("high ").is_some_and(|n| n.trim() != "0"));
    past && std::fs::write(cgroup.join("memory.high"), "max").is_ok()
}

/// Puts the app `pid` into its cgroup; None (and the cgroup gone) where it cannot: it runs held by the host alone.
fn join_cgroup(cgroup: PathBuf, app: &str, pid: u32) -> Option<PathBuf> {
    if std::fs::write(cgroup.join("cgroup.procs"), pid.to_string()).is_err() {
        eprintln!("oscairn-ui: app {app} not in its cgroup");
        let _ = std::fs::remove_dir(&cgroup);
        return None;
    }
    Some(cgroup)
}

/// Reads an app's output until its end: into its log at `path` (moved to `.log.1` and begun afresh at LOG_LIMIT), and
/// its last LOG_TAIL bytes into `tail`. Without a log, only the tail is kept.
fn keep_output(mut from: std::io::PipeReader, path: Option<&Path>, tail: &Mutex<Vec<u8>>) {
    let mut log = path.and_then(|p| open_log(p).ok());
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        let n = match from.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        {
            let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
            t.extend_from_slice(&chunk[..n]);
            let over = t.len().saturating_sub(LOG_TAIL);
            t.drain(..over);
        }
        if let (Some(path), Some(file)) = (path, &mut log) {
            if file.metadata().map_or(0, |m| m.len()) + n as u64 > LOG_LIMIT {
                let _ = std::fs::rename(path, path.with_extension("log.1"));
                log = open_log(path).ok();
            }
            if let Some(file) = &mut log {
                let _ = file.write_all(&chunk[..n]);
            }
        }
    }
}

/// The app's log, appended to; moved aside first when it is past LOG_LIMIT already.
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= LOG_LIMIT) {
        std::fs::rename(path, path.with_extension("log.1"))?;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(path)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_apps_cgroup_holds_its_reservation_and_maximum() {
        // A plain folder stands in for the delegated subtree: what is written is what the kernel would be told.
        let root = std::env::temp_dir().join(format!("oscairn-ui-apps-cgroup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let made = join_cgroup(cgroup(&root, "com.example.gig", 40 << 20, 120 << 20, false).expect("made"), "com.example.gig", 4321).expect("joined");
        assert_eq!(made, root.join("apps/com.example.gig"));
        let read = |f: &str| std::fs::read_to_string(made.join(f)).unwrap();
        assert_eq!(read("memory.min"), (40u64 << 20).to_string());
        assert_eq!(read("memory.max"), (120u64 << 20).to_string());
        assert_eq!(read("memory.high"), (40u64 << 20).to_string());
        assert_eq!(read("memory.swap.max"), (120u64 << 20).to_string(), "swap to zram, up to its maximum");
        assert_eq!(read("pids.max"), "256");
        assert_eq!(read("cgroup.procs"), "4321");
        assert_eq!(std::fs::read_to_string(root.join("apps/cgroup.subtree_control")).unwrap(), "+memory");
        assert_eq!(std::fs::read_to_string(root.join("apps/memory.min")).unwrap(), "max", "or the kernel protects no app's");
        // The kernel counts it past its reservation: the limit there is lifted, or the app would be stalled from then on.
        assert!(!tripped(&made), "no count yet");
        std::fs::write(made.join("memory.events"), "low 3\nhigh 0\nmax 2\noom 0\n").unwrap();
        assert!(!tripped(&made) && read("memory.high") != "max", "within its reservation");
        std::fs::write(made.join("memory.events"), "low 0\nhigh 5\nmax 0\noom 0\n").unwrap();
        assert!(tripped(&made));
        assert_eq!(read("memory.high"), "max");
        // No reservation or maximum declared: none set.
        let free = cgroup(&root, "com.example.free", 0, 0, false).unwrap();
        for f in ["memory.high", "memory.max", "memory.swap.max"] {
            assert_eq!(std::fs::read_to_string(free.join(f)).unwrap(), "max", "{f}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_plugin_uis_cgroup_holds_its_processor_budget_and_an_apps_does_not() {
        let root = std::env::temp_dir().join(format!("oscairn-ui-apps-cgroup-cpu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let app = cgroup(&root, "com.example.gig", 0, 0, false).unwrap();
        assert!(!app.join("cpu.max").exists() && !app.join("cpu.weight").exists());
        let ui = cgroup(&root, "plugin-ui.3", 20 << 20, 20 << 20, true).unwrap();
        let read = |f: &str| std::fs::read_to_string(ui.join(f)).unwrap();
        assert_eq!((read("cpu.max").as_str(), read("cpu.weight").as_str()), ("50000 100000", "50"));
        assert_eq!(read("memory.max"), (20u64 << 20).to_string());
        assert_eq!(std::fs::read_to_string(root.join("apps/cgroup.subtree_control")).unwrap(), "+memory", "the last asked (+pids, +cpu, +memory), each its own write");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn every_app_has_a_maximum_and_none_overflows() {
        let of = |reserve, declared| maximum(&Manifest { reserve, maximum: declared, ..Default::default() });
        assert_eq!(of(20, 400), 400 << 20);
        assert_eq!(of(20, 0), 512 << 20, "none named");
        assert_eq!(of(900, 0), 900 << 20, "never less than it reserves");
        assert_eq!(of(0, (1 << 44) + 1), u64::MAX, "not 1 MiB");
        assert_eq!(of(u64::MAX, 0), u64::MAX);
    }

    #[test]
    fn an_apps_swapped_memory_is_its_memory() {
        assert_eq!(resident_and_swapped("Name:\tVmRSS: x\nVmHWM:\t  900 kB\nVmRSS:\t   100 kB\nRssAnon:\t 60 kB\nVmSwap:\t    28 kB\n"), 128 << 10);
        assert_eq!(resident_and_swapped(""), 0, "ended");
    }

    #[test]
    fn lost_answers_pending_opened_with_error() {
        let (tx, _rx) = channel();
        let posted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u64, Answer)>::new()));
        let sink = posted.clone();
        let mut worker = Worker {
            socket: PathBuf::from("/nonexistent"),
            data: None,
            registry: Box::new(Registry::default),
            post: Box::new(move |token, answer| sink.lock().unwrap().push((token, answer))),
            report: Box::new(|_| {}),
            offer: Box::new(|_| {}),
            offered: HashSet::new(),
            tx,
            stream: None,
            generation: 0,
            next: 0,
            pending: HashMap::from([
                (1, Pending::Request(To::Shell(10))),
                (2, Pending::Opened(To::Shell(20), 4242)),
            ]),
            out: HashMap::new(),
            forwarded: HashMap::new(),
            fds: VecDeque::new(),
            waiting: HashMap::new(),
            starting: HashMap::new(),
            children: HashMap::new(),
            crashes: HashMap::new(),
            measured: BTreeMap::new(),
            rolled_back: HashMap::new(),
            watcher: None,
            cgroups: None,
        };
        worker.lost("engine disconnected");
        let mut got = posted.lock().unwrap().clone();
        got.sort_by_key(|(t, _)| *t);
        assert_eq!(
            got,
            vec![
                (10, Err("engine disconnected".into())),
                (20, Err("engine disconnected".into())),
            ]
        );
    }
}
