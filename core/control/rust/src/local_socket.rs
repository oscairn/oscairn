// SPDX-License-Identifier: AGPL-3.0-or-later
//! JSON-RPC over the local transport (core/control/src/local_socket.cpp): `LocalServer`, which answers each connection
//! through a `JsonRpc` of its own on the control thread, and `LocalClient`. Includes the apps relay (`apps.connect`
//! handing a connection over via `SCM_RIGHTS` on Unix, `apps.request`/`answer`/`pong`, pings, `apps.status`, and freeing
//! app memory after disconnect), the load window (`load_window`, helper thread, `-32009` busy refusals, `engine.busy`),
//! each app's budget (`over_budget`, `-32010`), and `released()` (`engine.attach` and `engine.release`).

use crate::json::{self, Value};
use crate::local_transport::{self as local, ListenError, PollFd, Stream, UnixListener, UnixStream, POLLIN, POLLOUT};
use crate::rpc::{AppRelay, MAX_DEPTH, MAX_MESSAGE_BYTES};
use crate::{sys, JsonRpc, Session};
use oscairn_engine_core::process::unlock_stack;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const MAX_CLIENTS: usize = 8;
pub const MAX_APP_CLIENTS: usize = 16; // apps' connections (RFC 0022), counted apart
pub const MAX_CONNECTIONS_PER_APP: usize = 4; // of those, one app's
pub const MAX_REQUESTS_PER_APP: usize = 16; // an app's apps.request waiting for an answer
pub const MAX_QUEUED_BYTES: usize = local::MAX_QUEUED_BYTES;
pub const MAX_REQUESTS_PER_TICK: usize = 16; // per client

const TAKEOVER: Duration = Duration::from_millis(25); // local_socket.cpp:83
const HEARTBEAT_INTERVAL_NS: u64 = 1_000_000_000;
const APP_GRACE_NS: u64 = 3_000_000_000;
#[cfg(unix)]
const KEPT_FD_GRACE_NS: u64 = 5_000_000_000;
const SAVE_WAIT: Duration = Duration::from_millis(2000);
const CLOSE_WAIT: Duration = Duration::from_millis(3000);
const KILL_WAIT: Duration = Duration::from_millis(2000);

// RFC 0022 step 4, ported from local_socket.cpp:91-95.
const APP_RATE: f64 = 500.0;
const APP_BURST: f64 = 500.0;
const COSTLY_RATE: f64 = 4.0;
const COSTLY_BURST: f64 = 16.0;
const APP_FLOOD_NS: u64 = 3_000_000_000;
const APP_FLOOD_GAP_NS: u64 = 1_000_000_000;

const CONTROL_FREE: &[&str] = &["session.hello", "apps.connect", "apps.request", "apps.answer", "apps.pong", "subscribe", "unsubscribe"];
const DURING_LOAD: &[&str] = &["session.status", "parts.meters", "wires.meters", "notes.send", "notes.panic"];
// local_socket.cpp:99-116: every method not listed here is expensive for an app's budget.
const CHEAP_METHODS: &[&str] = &[
    "session.hello", "session.status", "subscribe", "unsubscribe", "hardware.capabilities",
    "apps.connect", "apps.request", "apps.answer", "apps.pong", "apps.front", "apps.registerSource", "apps.registerAudio", "apps.unregisterAudio", "apps.setAudio", "ports.list", "memory.reserve", "memory.unreserve",
    "notes.send", "notes.controller", "notes.panic", "transport.set", "transport.get", "scenes.select", "controls.set", "pads.play", "pads.pressure",
    "graph.get", "params.list", "params.get", "params.text", "widgets.data", "ui.channels", "ui.read", "ui.send", "ui.performance", "params.set", "params.gesture", "pads.get", "pads.set", "input.get", "input.set", "play.get", "play.set",
    "assignments.get", "assignments.controls", "assignments.set", "assignments.link", "assignments.latch", "assignments.reset", "assignments.takeUp",
    "harmony.get", "harmony.set", "parts.meters", "wires.meters", "sounds.get", "sounds.discard", "effects.resources", "state.info", "window.info",
    "properties.list", "properties.get", "properties.request", "edit.history", "settings.keepTempo", "settings.usbLevel", "settings.usbOutput", "audio.outputMode", "audio.outputMirrors",
    "graph.remove", "graph.connect", "graph.disconnect", "graph.map", "graph.unmap", "graph.enable", "graph.role", "master.set",
    "parts.input", "parts.output", "parts.send", "parts.level", "parts.name", "parts.solo", "parts.pan", "parts.midiOut", "parts.lane",
    "wires.channels", "wires.enable", "wires.mix", "wires.zones",
    "scenes.remove", "scenes.name", "scenes.scope", "scenes.transition", "scenes.tempo", "scenes.untouched",
    "controls.add", "controls.remove", "controls.name", "controls.targets", "controls.source", "controls.addMorph", "controls.copyMorph",
    "library.types", "library.folders", "library.libraries", "performance.info",
    "audition.get", "record.get", "record.takes", "record.storage", "record.exportJob", "record.exportCancel", "assets.libraries", "versions.job",
    "controllers.get", "controllers.view", "controllers.inputs", "controllers.resetShift", "panel.lamps",
    "packages.job", "packages.preinstalled",
    "memory.state", "memory.lock", "memory.unlock", "engine.timing",
];

#[derive(Clone, Copy)]
struct Budget {
    all: f64,
    costly: f64,
    at: u64,
    flood_since: u64,
    flood_last: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self { all: APP_BURST, costly: COSTLY_BURST, at: 0, flood_since: 0, flood_last: 0 }
    }
}

enum BudgetDecision {
    Run { expensive: bool, deferred: bool },
    Refuse { reply: Option<String> },
}

struct Relayed {
    end: u64,
    app: String,
    bytes: usize,
}

struct Peer {
    id: u64,
    stream: Stream,
    /// Temporarily `None` while this peer's request is running on the control thread with `state` unlocked.
    rpc: Option<JsonRpc>,
    app: String,
    main: bool,
    host: u64,
    pings: u32,
    answered: u32,
    silent_since: u64,
    notices: Vec<(String, String)>, // (JSON line, source app or empty)
    relayed: VecDeque<Relayed>,
    /// A copy of the other end handed to `apps.connect`, held until this connection speaks or 5 s pass.
    #[cfg(unix)]
    kept: Option<UnixStream>,
    #[cfg(unix)]
    kept_since: u64,
    spoke: bool,
    held: bool,
}

impl Peer {
    fn new(id: u64, stream: Stream) -> Self {
        Peer {
            id,
            stream,
            rpc: Some(JsonRpc::new()),
            app: String::new(),
            main: false,
            host: 0,
            pings: 0,
            answered: 0,
            silent_since: 0,
            notices: Vec::new(),
            relayed: VecDeque::new(),
            #[cfg(unix)]
            kept: None,
            #[cfg(unix)]
            kept_since: 0,
            spoke: false,
            held: false,
        }
    }

    fn notice(&mut self, method: &str, params: &str, from: &str) {
        let line = format!(r#"{{"jsonrpc":"2.0","method":{},"params":{params}}}"#, json::quote(method));
        self.notices.push((line, from.to_owned()));
    }

    fn queue_notices(&mut self) -> io::Result<()> {
        if !self.stream.eof {
            for (line, from) in &self.notices {
                self.stream.queue(line.as_bytes())?;
                if !from.is_empty() {
                    self.relayed.push_back(Relayed { end: self.stream.total, app: from.clone(), bytes: line.len() + 1 });
                }
            }
        }
        self.notices.clear();
        Ok(())
    }

    fn relayed_for(&mut self, app: &str) -> usize {
        let pending = (self.stream.output.len() - self.stream.sent) as u64;
        let written = self.stream.total.saturating_sub(pending);
        while self.relayed.front().is_some_and(|r| r.end <= written) {
            let _ = self.relayed.pop_front();
        }
        let in_stream: usize = self.relayed.iter().filter(|r| r.app == app).map(|r| r.bytes).sum();
        let in_notices: usize = self.notices.iter().filter(|(_, from)| from == app).map(|(text, _)| text.len() + 1).sum();
        in_stream.saturating_add(in_notices)
    }
}

#[derive(Clone, Copy)]
struct Pending {
    asker: u64,
    answerer: u64,
}

struct Ending {
    app: String,
    app_peer: u64,
    host: u64,
    peers: Vec<u64>,
    stage: u8,
    request: u32,
    until: Instant,
}

struct ServerState {
    listener: Option<UnixListener>,
    path: Option<PathBuf>,
    endpoint: local::Identity,
    peers: Vec<Peer>,
    joining: Vec<Peer>,
    next_peer: u64,
    last_ping: u64,
    apps_gone: BTreeMap<String, u64>,
    launches_gone: BTreeMap<String, u64>,
    next_request: u32,
    #[cfg(unix)]
    passing: Option<UnixStream>,
    requests: BTreeMap<u32, Pending>,
    endings: Vec<Ending>,
    ended: Vec<String>,
    ever_attached: bool,
    abandoned: bool,
    runner_id: Option<u64>,
    runner_follows: bool, // `status`: its rpc is away while it runs
    run_line: Vec<u8>,
    run_since: Instant,
    run_sequence: u64, // the Session's change sequence as it began: who subscribes meanwhile hears what it changes
    run_method: String,
    served: bool,
    refused: BTreeSet<u64>,
    host_now: u64,
    host_at: Instant,
    window_active: bool,
    budgets: BTreeMap<String, Budget>,
    yield_app_costly_until: Option<Instant>,
}

impl Default for ServerState {
    fn default() -> Self {
        let now = Instant::now();
        ServerState {
            listener: None,
            path: None,
            endpoint: local::Identity::default(),
            peers: Vec::new(),
            joining: Vec::new(),
            next_peer: 1,
            last_ping: 0,
            apps_gone: BTreeMap::new(),
            launches_gone: BTreeMap::new(),
            next_request: 1,
            #[cfg(unix)]
            passing: None,
            requests: BTreeMap::new(),
            endings: Vec::new(),
            ended: Vec::new(),
            ever_attached: false,
            abandoned: false,
            runner_id: None,
            runner_follows: false,
            run_line: Vec::new(),
            run_since: now,
            run_sequence: 0,
            run_method: String::new(),
            served: false,
            refused: BTreeSet::new(),
            host_now: 0,
            host_at: now,
            window_active: false,
            budgets: BTreeMap::new(),
            yield_app_costly_until: None,
        }
    }
}

struct RunSignal {
    started: u64,
    running: bool,
    stopping: bool,
}

struct Shared {
    state: Mutex<ServerState>,
    run: (Mutex<RunSignal>, Condvar),
}

fn lock_state(m: &Mutex<ServerState>) -> MutexGuard<'_, ServerState> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock_run(m: &Mutex<RunSignal>) -> MutexGuard<'_, RunSignal> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn id_token(id: &Value) -> String {
    match id {
        Value::String(s) => json::quote(s),
        Value::Number(n) => n.clone(),
        _ => "null".to_owned(),
    }
}

fn method_of(request: &Value) -> Option<&str> {
    match request.member("method") {
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn poll_or_sleep(fds: &mut [PollFd], timeout_ms: i32) {
    if fds.is_empty() {
        if timeout_ms > 0 {
            std::thread::sleep(Duration::from_millis(timeout_ms as u64));
        }
    } else {
        let _ = sys::poll(fds, timeout_ms);
    }
}

impl ServerState {
    fn clock(&self) -> u64 {
        let elapsed = u64::try_from(self.host_at.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.host_now.saturating_add(elapsed)
    }
    /// local_socket.cpp:388-426: two token buckets per app, with the C++ refusal and flood behavior.
    fn over_budget(&mut self, peer_id: u64, line: &[u8], defer_expensive: bool) -> Result<BudgetDecision, String> {
        let app = self.peer_by_id(peer_id).map(|p| p.app.clone()).unwrap_or_default();
        let parsed = if json::preflight(line, MAX_DEPTH).is_some() { None } else { json::parse(line) };
        let doc = parsed.filter(|d| matches!(d, Value::Object(_) | Value::Array(_)));
        let mut cheap = 1.0;
        let mut dear = 0.0;
        let mut asked = Vec::new();
        if let Some(doc) = &doc {
            match doc {
                Value::Object(_) => {
                    asked.push(doc);
                    if !method_of(doc).is_some_and(|m| CHEAP_METHODS.contains(&m)) {
                        dear += 1.0;
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        asked.push(item);
                        if matches!(item, Value::Object(_)) && !method_of(item).is_some_and(|m| CHEAP_METHODS.contains(&m)) {
                            dear += 1.0;
                        }
                    }
                    cheap = (asked.len() as f64).max(1.0);
                }
                _ => {}
            }
        }
        let expensive = dear > 0.0;
        let now = self.clock();
        let (flood, decision) = {
            let b = self.budgets.entry(app.clone()).or_default();
            let dt = if now > b.at && b.at != 0 { (now - b.at) as f64 / 1e9 } else { 0.0 };
            b.at = now;
            b.all = APP_BURST.min(b.all + dt * APP_RATE);
            b.costly = COSTLY_BURST.min(b.costly + dt * COSTLY_RATE);
            if b.all >= cheap && b.costly >= dear {
                if defer_expensive && dear > 0.0 {
                    return Ok(BudgetDecision::Run { expensive, deferred: true });
                }
                b.all -= cheap;
                b.costly -= dear;
                return Ok(BudgetDecision::Run { expensive, deferred: false });
            }
            let wait = ((cheap - b.all).max(0.0) / APP_RATE).max((dear - b.costly).max(0.0) / COSTLY_RATE);
            b.flood_since = if b.flood_last != 0 && now - b.flood_last < APP_FLOOD_GAP_NS { b.flood_since } else { now };
            b.flood_last = now;
            let flood = now - b.flood_since >= APP_FLOOD_NS;
            let retry = if dear > COSTLY_BURST {
                String::new()
            } else {
                format!(",\"data\":{{\"retryMs\":{}}}", (wait * 1000.0).ceil() as u64 + 1)
            };
            let message = json::quote("This app is sending too much; this did not run.");
            let mut out = Vec::new();
            for request in asked {
                if matches!(request, Value::Object(_)) {
                    if let Some(id) = request.member("id") {
                        out.push(format!(
                            r#"{{"jsonrpc":"2.0","id":{},"error":{{"code":-32010,"message":{message}{retry}}}}}"#,
                            id_token(id)
                        ));
                    }
                }
            }
            let reply = if out.is_empty() {
                None
            } else if matches!(&doc, Some(Value::Array(_))) {
                Some(format!("[{}]", out.join(",")))
            } else {
                out.into_iter().next()
            };
            (flood, BudgetDecision::Refuse { reply })
        };
        if flood {
            for peer in self.peers.iter_mut().chain(self.joining.iter_mut()) {
                if peer.app == app {
                    peer.stream.close();
                }
            }
            return Err("An app sending too much".to_owned());
        }
        Ok(decision)
    }


    fn all_peers(&self) -> impl Iterator<Item = &Peer> {
        self.peers.iter().chain(self.joining.iter())
    }

    fn peer_by_id(&self, id: u64) -> Option<&Peer> {
        self.peers.iter().chain(self.joining.iter()).find(|p| p.id == id)
    }

    fn peer_by_id_mut(&mut self, id: u64) -> Option<&mut Peer> {
        self.peers.iter_mut().chain(self.joining.iter_mut()).find(|p| p.id == id)
    }

    fn find_newest_open(&self, pred: impl Fn(&Peer) -> bool) -> Option<u64> {
        let mut found = None;
        for p in self.all_peers() {
            if p.stream.is_open() && pred(p) {
                found = Some(p.id);
            }
        }
        found
    }

    fn trusted_count(&self) -> usize {
        self.all_peers().filter(|p| p.app.is_empty() && p.stream.is_open()).count()
    }

    fn check_room(&mut self, to_id: u64, app: &str, bytes: usize) -> Result<(), String> {
        let mut apps = BTreeSet::new();
        apps.insert(app.to_owned());
        for p in self.all_peers() {
            if p.main && p.host == to_id && p.stream.is_open() {
                apps.insert(p.app.clone());
            }
        }
        let app_count = apps.len().max(1);
        let Some(to) = self.peer_by_id_mut(to_id) else {
            return Err("The app's host is gone".to_owned());
        };
        let mut queued = (to.stream.output.len() - to.stream.sent).saturating_add(bytes);
        for (n, _) in &to.notices {
            queued = queued.saturating_add(n.len() + 1);
        }
        let held = to.relayed_for(app);
        if (held > 0 && held.saturating_add(bytes) > MAX_QUEUED_BYTES / 2 / app_count) || queued > MAX_QUEUED_BYTES / 4 * 3 {
            return Err("The app's host is not reading; this did not run".to_owned());
        }
        Ok(())
    }

    fn relay_connect(&mut self, from_id: u64, from: (Option<u32>, Option<u32>), named: &str, permissions: Option<u32>, node: Option<u32>, inputs: u8) -> Result<String, String> {
        let (from_perms, from_node) = from;
        #[cfg(not(unix))]
        {
            // shortcut: no SCM_RIGHTS on Windows, so apps.connect is refused there; handing the connection over
            // comes with app hosting on Windows (RFC 0041, #167).
            let _ = (from_id, from_perms, from_node, named, permissions, node, inputs);
            Err("apps.connect: handing a connection over is not on Windows yet".to_owned())
        }
        #[cfg(unix)]
        {
            let Some((from_app, from_host, from_peer_id)) = self.peer_by_id(from_id).map(|p| (p.app.clone(), p.host, p.id)) else {
                return Err("apps: an adapter without its connection".to_owned());
            };
            let app = if named.is_empty() { from_app.as_str() } else { named };
            if app.is_empty() {
                return Err("apps.connect names the app".to_owned());
            }
            if !from_app.is_empty() && app != from_app {
                return Err("An app asks for connections for itself only".to_owned());
            }
            if !from_app.is_empty() && permissions.is_some() {
                return Err("An app's connections keep its own permissions".to_owned());
            }
            // A plugin's UI (RFC 0048) is given one connection, bound to its plugin's node, by the host alone.
            if from_node.is_some() {
                return Err("A plugin's UI asks for no further connections".to_owned());
            }
            if !from_app.is_empty() && node.is_some() {
                return Err("Only the host binds a connection to a node".to_owned());
            }
            if self.passing.is_some() {
                return Err("One connection per request".to_owned());
            }
            let (mut apps, mut its) = (0usize, 0usize);
            for p in self.all_peers() {
                if !p.app.is_empty() {
                    apps += 1;
                }
                if p.app == app && p.stream.is_open() && !p.stream.eof {
                    its += 1;
                }
            }
            if apps >= MAX_APP_CLIENTS {
                return Err("Too many app connections".to_owned());
            }
            if its >= MAX_CONNECTIONS_PER_APP {
                return Err("Too many connections for this app".to_owned());
            }
            let (server_end, client_end) = UnixStream::pair().map_err(|e| format!("Cannot make a connection: {e}"))?;
            let kept = client_end.try_clone().ok();
            let stream = Stream::new(server_end).map_err(|e| format!("Cannot make a connection: {e}"))?;
            let connection = self.next_peer;
            self.next_peer = self.next_peer.saturating_add(1);
            let mut peer = Peer::new(connection, stream);
            peer.app = app.to_owned();
            peer.main = from_app.is_empty();
            peer.host = if from_app.is_empty() { from_peer_id } else { from_host };
            peer.kept = kept;
            if let Some(rpc) = peer.rpc.as_mut() {
                rpc.set_app(app.to_owned());
                let grant = if from_app.is_empty() { permissions.unwrap_or(0) } else { from_perms.unwrap_or(0) };
                rpc.restrict(grant);
                if let Some(n) = node {
                    rpc.scope(n, inputs);
                }
            }
            let reply = format!(r#"{{"app":{},"connection":{connection}}}"#, json::quote(app));
            self.joining.push(peer);
            self.passing = Some(client_end);
            Ok(reply)
        }
    }

    fn relay_request(&mut self, from_id: u64, app: &str, action: &str, argument: &str) -> Result<String, String> {
        let Some((from_app, from_host)) = self.peer_by_id(from_id).map(|p| (p.app.clone(), p.host)) else {
            return Err("apps: an adapter without its connection".to_owned());
        };
        let to_id = if !from_app.is_empty() {
            if !app.is_empty() {
                return Err("An app's requests go to its host, which decides who answers".to_owned());
            }
            self.find_newest_open(|p| p.id == from_host).ok_or_else(|| "The app's host is gone".to_owned())?
        } else {
            if app.is_empty() {
                return Err("A request names the app it is for".to_owned());
            }
            self.find_newest_open(|p| p.main && p.app == app && p.host == from_id)
                .ok_or_else(|| format!("{app} is not connected"))?
        };
        if !from_app.is_empty() {
            let waiting = self
                .requests
                .values()
                .filter(|r| self.peer_by_id(r.asker).is_some_and(|p| p.stream.is_open() && p.app == from_app))
                .count();
            if waiting >= MAX_REQUESTS_PER_APP {
                return Err(format!("This app has {MAX_REQUESTS_PER_APP} requests waiting for an answer"));
            }
        }
        let n = self.next_request;
        self.next_request = self.next_request.wrapping_add(1);
        let params = format!(
            r#"{{"request":{n},"app":{},"action":{},"argument":{}}}"#,
            json::quote(&from_app),
            json::quote(action),
            json::quote(argument)
        );
        if !from_app.is_empty() {
            self.check_room(to_id, &from_app, params.len() + 64)?;
        }
        self.requests.insert(n, Pending { asker: from_id, answerer: to_id });
        if let Some(to) = self.peer_by_id_mut(to_id) {
            to.notice("apps.requested", &params, &from_app);
        }
        Ok(format!(r#"{{"request":{n}}}"#))
    }

    fn relay_answer(&mut self, from_id: u64, request: u64, result: &str) -> Result<String, String> {
        let Some(from_app) = self.peer_by_id(from_id).map(|p| p.app.clone()) else {
            return Err("apps: an adapter without its connection".to_owned());
        };
        let key = u32::try_from(request).map_err(|_| "No such request for this connection".to_owned())?;
        let Some(&pending) = self.requests.get(&key) else {
            return Err("No such request for this connection".to_owned());
        };
        if pending.answerer != from_id {
            return Err("No such request for this connection".to_owned());
        }
        let params = format!(r#"{{"request":{request},"result":{}}}"#, json::quote(result));
        let to_id = self.find_newest_open(|p| p.id == pending.asker);
        if let Some(to_id) = to_id {
            let to_is_host = self.peer_by_id(to_id).is_some_and(|p| p.app.is_empty());
            if !from_app.is_empty() && to_is_host {
                self.check_room(to_id, &from_app, params.len() + 64)?;
            }
        }
        self.requests.remove(&key);
        if let Some(to_id) = to_id {
            if let Some(to) = self.peer_by_id_mut(to_id) {
                to.notice("apps.answered", &params, &from_app);
            }
        }
        Ok(r#"{"answered":true}"#.to_owned())
    }

    fn relay_pong(&mut self, from_id: u64, ping: u64) -> Result<String, String> {
        let Some(from) = self.peer_by_id_mut(from_id) else {
            return Err("apps: an adapter without its connection".to_owned());
        };
        if from.main && ping <= u64::from(from.pings) && ping > u64::from(from.answered) {
            from.answered = ping as u32;
            if from.answered == from.pings {
                from.silent_since = 0;
            }
        }
        Ok(r#"{"accepted":true}"#.to_owned())
    }

    fn answer_peer(&mut self, peer_id: u64, reply: Option<&str>) -> io::Result<()> {
        #[cfg(unix)]
        let passed = self.passing.take();
        let Some(reply) = reply else {
            return Ok(());
        };
        let Some(peer) = self.peer_by_id_mut(peer_id) else {
            return Ok(());
        };
        let at = peer.stream.queue_at(reply.as_bytes())?;
        #[cfg(unix)]
        if let Some(fd) = passed {
            peer.stream.queue_descriptor(at, fd);
        }
        #[cfg(not(unix))]
        let _ = at;
        Ok(())
    }

    fn accept(&mut self, into_joining: bool) {
        let Some(listener) = self.listener.take() else { return };
        for _ in 0..MAX_CLIENTS {
            match listener.accept() {
                Ok((socket, _)) if self.trusted_count() < MAX_CLIENTS => match Stream::new(socket) {
                    Ok(stream) => {
                        let id = self.next_peer;
                        self.next_peer = self.next_peer.saturating_add(1);
                        let peer = Peer::new(id, stream);
                        if into_joining {
                            self.joining.push(peer);
                        } else {
                            self.peers.push(peer);
                        }
                    }
                    Err(e) => eprintln!("oscairn: a new control client: {e}"),
                },
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                // ECONNABORTED, EMFILE and the like belong to that connection: never stop the engine.
                Err(e) => {
                    eprintln!("oscairn: accept: {e}");
                    break;
                }
            }
        }
        self.listener = Some(listener);
    }

    fn heartbeat(&mut self, now: u64) {
        if self.last_ping != 0 && now >= self.last_ping && now - self.last_ping < HEARTBEAT_INTERVAL_NS {
            return;
        }
        self.last_ping = now;
        let mut status: BTreeMap<u64, Vec<String>> = BTreeMap::new();
        let served = self.served;
        for p in self.all_peers() {
            if p.main && p.stream.is_open() {
                let silent = if p.silent_since != 0 && !served && now > p.silent_since { (now - p.silent_since) / 1_000_000 } else { 0 };
                status
                    .entry(p.host)
                    .or_default()
                    .push(format!(r#"{{"app":{},"connection":{},"silent":{silent}}}"#, json::quote(&p.app), p.id));
            }
        }
        for p in self.peers.iter_mut().chain(self.joining.iter_mut()) {
            if let Some(entries) = status.get(&p.id) {
                p.notice("apps.status", &format!(r#"{{"apps":[{}]}}"#, entries.join(",")), "");
            }
        }
        for p in self.peers.iter_mut().chain(self.joining.iter_mut()) {
            if p.main {
                p.pings = p.pings.wrapping_add(1);
                if p.silent_since == 0 {
                    p.silent_since = now;
                }
                let ping = p.pings;
                p.notice("apps.ping", &format!(r#"{{"ping":{ping}}}"#), "");
            }
        }
    }

    fn is_app_running(&self, app: &str) -> bool {
        self.all_peers().any(|p| p.app == app && p.stream.is_open() && !p.stream.eof)
    }

    fn let_go(&mut self, app: &str) {
        let Some((main_id, host)) = self.find_newest_open(|p| p.main && p.app == app).and_then(|id| self.peer_by_id(id).map(|p| (p.id, p.host))) else {
            self.ended.push(app.to_owned());
            return;
        };
        let had: Vec<u64> = self.all_peers().filter(|p| p.app == app && p.stream.is_open()).map(|p| p.id).collect();
        self.endings.push(Ending { app: app.to_owned(), app_peer: main_id, host, peers: had, stage: 0, request: 0, until: Instant::now() });
        self.advance_endings();
    }

    fn advance_endings(&mut self) {
        let now = Instant::now();
        let mut i = 0;
        while i < self.endings.len() {
            let (app_peer, host, stage, req, until, gone, app_name) = match self.endings.get(i) {
                Some(e) => {
                    let gone = self.find_newest_open(|p| e.peers.contains(&p.id)).is_none();
                    (e.app_peer, e.host, e.stage, e.request, e.until, gone, e.app.clone())
                }
                None => break,
            };
            let answered = req != 0 && !self.requests.contains_key(&req);
            let mut send_stage: Option<(u64, &str, String, Duration)> = None;
            let mut done = false;
            if gone {
                done = true;
            } else if stage == 0 {
                send_stage = Some((app_peer, "app.save", "letGo".to_owned(), SAVE_WAIT));
            } else if stage == 1 {
                if answered || req == 0 || now >= until {
                    send_stage = Some((host, "app.close", app_name.clone(), CLOSE_WAIT));
                }
            } else if stage == 2 {
                if answered {
                    done = true;
                } else if now >= until {
                    send_stage = Some((host, "app.kill", app_name.clone(), KILL_WAIT));
                }
            } else {
                done = answered || now >= until;
            }
            if let Some((who, action, argument, wait)) = send_stage {
                self.requests.remove(&req);
                let mut new_req = 0;
                if let Some(target_id) = self.find_newest_open(|p| p.id == who) {
                    new_req = self.next_request;
                    self.next_request = self.next_request.wrapping_add(1);
                    self.requests.insert(new_req, Pending { asker: 0, answerer: target_id });
                    if let Some(peer) = self.peer_by_id_mut(target_id) {
                        let params = format!(r#"{{"request":{new_req},"app":"","action":{},"argument":{}}}"#, json::quote(action), json::quote(&argument));
                        peer.notice("apps.requested", &params, "");
                    }
                }
                if let Some(e) = self.endings.get_mut(i) {
                    e.request = new_req;
                    e.until = now + wait;
                    e.stage += 1;
                }
            }
            if done {
                self.requests.remove(&req);
                let removed = self.endings.remove(i);
                self.ended.push(removed.app);
            } else {
                i += 1;
            }
        }
    }

    fn helper_poll_fds(&self) -> Vec<PollFd> {
        let mut fds = Vec::new();
        if let Some(listener) = &self.listener {
            fds.push(PollFd::new(sys::raw(listener), POLLIN));
        }
        for p in self.all_peers() {
            if p.stream.is_open() && Some(p.id) != self.runner_id {
                let events = if p.stream.eof || p.held { 0 } else { POLLIN } | if p.stream.output.is_empty() { 0 } else { POLLOUT };
                if let (true, Some(raw)) = (events != 0, p.stream.raw()) {
                    fds.push(PollFd::new(raw, events));
                }
            }
        }
        fds
    }

    /// Helper pass while a request runs long on the control thread. `session` is `Some` only inside `load_window`.
    fn serve_helper(&mut self, mut session: Option<&mut Session>) {
        let now = self.clock();
        if !self.served {
            self.served = true;
            self.run_method = json::parse(&self.run_line)
                .filter(|d| matches!(d, Value::Object(_)))
                .and_then(|d| method_of(&d).map(str::to_owned))
                .unwrap_or_else(|| "a batch".to_owned());
        }
        self.accept(true);
        let ids: Vec<u64> = self
            .all_peers()
            .filter(|p| Some(p.id) != self.runner_id && p.stream.is_open())
            .map(|p| p.id)
            .collect();
        for id in ids {
            let mut requests = 0usize;
            let mut reads = 0usize;
            loop {
                if requests >= MAX_REQUESTS_PER_TICK {
                    break;
                }
                let next = {
                    let Some(peer) = self.peer_by_id_mut(id) else { break };
                    if peer.held || !peer.stream.is_open() {
                        break;
                    }
                    if let Some(line) = peer.stream.line() {
                        Ok(Some(line))
                    } else if reads >= 16 {
                        Ok(None)
                    } else {
                        reads += 1;
                        match peer.stream.read(MAX_MESSAGE_BYTES + 1) {
                            Ok(true) => continue,
                            Ok(false) => Ok(None),
                            Err(e) => Err(e),
                        }
                    }
                };
                let line = match next {
                    Ok(Some(line)) => line,
                    Ok(None) => break,
                    Err(_) => {
                        if let Some(peer) = self.peer_by_id_mut(id) {
                            peer.stream.close();
                        }
                        break;
                    }
                };
                if line.len() > MAX_MESSAGE_BYTES {
                    if let Some(peer) = self.peer_by_id_mut(id) {
                        peer.stream.close();
                    }
                    break;
                }
                let app = self.peer_by_id(id).map(|p| p.app.clone()).unwrap_or_default();
                if !app.is_empty() {
                    match self.over_budget(id, &line, false) {
                        Ok(BudgetDecision::Refuse { reply, .. }) => {
                            if self.answer_peer(id, reply.as_deref()).is_err() {
                                if let Some(peer) = self.peer_by_id_mut(id) {
                                    peer.stream.close();
                                }
                                break;
                            }
                            if let Some(peer) = self.peer_by_id_mut(id) {
                                peer.spoke = true;
                            }
                            requests += 1;
                            continue;
                        }
                        Ok(BudgetDecision::Run { .. }) => {}
                        Err(_) => {
                            if let Some(peer) = self.peer_by_id_mut(id) {
                                peer.stream.close();
                            }
                            break;
                        }
                    }
                }
                let (reply, held) = self.refuse_or_serve(id, &line, session.as_deref_mut());
                if held {
                    if let Some(peer) = self.peer_by_id_mut(id) {
                        peer.held = true;
                        let mut restored = Vec::with_capacity(line.len() + 1 + peer.stream.input.len());
                        restored.extend_from_slice(&line);
                        restored.push(b'\n');
                        restored.extend_from_slice(&peer.stream.input);
                        peer.stream.input = restored;
                    }
                    break;
                }
                if self.answer_peer(id, reply.as_deref()).is_err() {
                    if let Some(peer) = self.peer_by_id_mut(id) {
                        peer.stream.close();
                    }
                    break;
                }
                if let Some(peer) = self.peer_by_id_mut(id) {
                    peer.spoke = true;
                }
                requests += 1;
            }
        }
        self.advance_endings();
        self.heartbeat(now);
        let runner_id = self.runner_id;
        for peer in self.peers.iter_mut().chain(self.joining.iter_mut()) {
            if !peer.stream.is_open() || Some(peer.id) == runner_id {
                continue;
            }
            let ok = (|| -> io::Result<()> {
                peer.queue_notices()?;
                peer.stream.flush()?;
                if peer.stream.eof && !peer.stream.has_line() && peer.stream.output.is_empty() {
                    peer.stream.close();
                }
                Ok(())
            })();
            if ok.is_err() {
                peer.stream.close();
            }
        }
    }

    fn refuse_or_serve(&mut self, peer_id: u64, line: &[u8], session: Option<&mut Session>) -> (Option<String>, bool) {
        let sequence = self.run_sequence;
        let parsed = if json::preflight(line, MAX_DEPTH).is_some() { None } else { json::parse(line) };
        let Some(doc) = parsed.filter(|d| matches!(d, Value::Object(_) | Value::Array(_))) else {
            let reply = self.peer_by_id_mut(peer_id).and_then(|p| p.rpc.as_mut()).and_then(|r| r.dispatch_control_free(sequence, line, None));
            return (reply, false);
        };
        if matches!(doc, Value::Object(_)) {
            if let Some(method) = method_of(&doc) {
                if CONTROL_FREE.contains(&method) {
                    let Some(mut rpc) = self.peer_by_id_mut(peer_id).and_then(|p| p.rpc.take()) else {
                        return (None, false);
                    };
                    let perms = rpc.permissions();
                    let mut relay = LockedRelay { state: self, peer_id, perms, node: rpc.node() };
                    let reply = rpc.dispatch_control_free(sequence, line, Some(&mut relay));
                    if let Some(p) = self.peer_by_id_mut(peer_id) {
                        p.rpc = Some(rpc);
                    }
                    return (reply, false);
                }
                if DURING_LOAD.contains(&method) {
                    if let Some(session) = session {
                        let Some(mut rpc) = self.peer_by_id_mut(peer_id).and_then(|p| p.rpc.take()) else {
                            return (None, false);
                        };
                        let perms = rpc.permissions();
                        let mut relay = LockedRelay { state: self, peer_id, perms, node: rpc.node() };
                        let reply = rpc.dispatch_with_relay(session, line, Some(&mut relay));
                        if let Some(p) = self.peer_by_id_mut(peer_id) {
                            p.rpc = Some(rpc);
                        }
                        return (reply, false);
                    }
                }
            }
        }
        let ms = self.run_since.elapsed().as_millis();
        let method = &self.run_method;
        let msg = json::quote(&format!("The engine is busy ({method}); this did not run. Ask again when it is done."));
        let busy_method = json::quote(method);
        let format_busy = |req: &Value| -> Option<String> {
            let Value::Object(_) = req else { return None };
            let id = req.member("id")?;
            Some(format!(
                r#"{{"jsonrpc":"2.0","id":{},"error":{{"code":-32009,"message":{msg},"data":{{"busy":{busy_method},"ms":{ms}}}}}}}"#,
                id_token(id)
            ))
        };
        let mut out = Vec::new();
        let is_object = matches!(doc, Value::Object(_));
        let all = match &doc {
            Value::Object(_) => match format_busy(&doc) {
                Some(r) => {
                    out.push(r);
                    true
                }
                None => false,
            },
            Value::Array(items) => {
                let mut ok = !items.is_empty();
                for item in items {
                    if let Some(r) = format_busy(item) {
                        out.push(r);
                    } else {
                        ok = false;
                        break;
                    }
                }
                ok
            }
            _ => false,
        };
        if !all {
            return (None, true);
        }
        self.refused.insert(peer_id);
        let reply = if is_object { out.into_iter().next() } else { Some(format!("[{}]", out.join(","))) };
        (reply, false)
    }

    fn collect_expired(map: &mut BTreeMap<String, u64>, peers: &[Peer], joining: &[Peer], launches: bool, gone: u64, out: &mut Vec<String>) {
        let mut keep = BTreeMap::new();
        let entries = std::mem::take(map);
        for (app, since) in entries {
            let back = peers.iter().chain(joining.iter()).any(|p| {
                p.stream.is_open() && (p.app == app || (launches && p.rpc.as_ref().is_some_and(|r| r.launched().iter().any(|l| l == &app))))
            });
            if !back && gone >= since && gone - since < APP_GRACE_NS {
                keep.insert(app, since);
            } else if !back {
                out.push(app);
            }
        }
        *map = keep;
    }
}

struct LockedRelay<'a> {
    state: &'a mut ServerState,
    peer_id: u64,
    perms: Option<u32>,
    node: Option<u32>,
}

impl AppRelay for LockedRelay<'_> {
    fn connect(&mut self, app: &str, permissions: Option<u32>, node: Option<u32>, inputs: u8) -> Result<String, String> {
        self.state.relay_connect(self.peer_id, (self.perms, self.node), app, permissions, node, inputs)
    }
    fn request(&mut self, app: &str, action: &str, argument: &str) -> Result<String, String> {
        self.state.relay_request(self.peer_id, app, action, argument)
    }
    fn answer(&mut self, request: u64, result: &str) -> Result<String, String> {
        self.state.relay_answer(self.peer_id, request, result)
    }
    fn pong(&mut self, ping: u64) -> Result<String, String> {
        self.state.relay_pong(self.peer_id, ping)
    }
}

struct SharedRelay<'a> {
    shared: &'a Shared,
    peer_id: u64,
    perms: Option<u32>,
    node: Option<u32>,
}

impl AppRelay for SharedRelay<'_> {
    fn connect(&mut self, app: &str, permissions: Option<u32>, node: Option<u32>, inputs: u8) -> Result<String, String> {
        lock_state(&self.shared.state).relay_connect(self.peer_id, (self.perms, self.node), app, permissions, node, inputs)
    }
    fn request(&mut self, app: &str, action: &str, argument: &str) -> Result<String, String> {
        lock_state(&self.shared.state).relay_request(self.peer_id, app, action, argument)
    }
    fn answer(&mut self, request: u64, result: &str) -> Result<String, String> {
        lock_state(&self.shared.state).relay_answer(self.peer_id, request, result)
    }
    fn pong(&mut self, ping: u64) -> Result<String, String> {
        lock_state(&self.shared.state).relay_pong(self.peer_id, ping)
    }
}

#[cfg(test)]
type DispatchHook = Box<dyn FnMut(&mut Session, &[u8])>;

thread_local! {
    static ACTIVE_SERVER: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
    #[cfg(test)]
    static DISPATCH_HOOK: RefCell<Option<DispatchHook>> = const { RefCell::new(None) };
}

struct ActiveServerGuard(Option<Arc<Shared>>);
impl Drop for ActiveServerGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        ACTIVE_SERVER.with(|cell| *cell.borrow_mut() = prev);
    }
}

/// Runs `work` on the current (control) thread while temporarily lending `session` to a scoped helper
/// thread so safe requests (`session.status`, `parts.meters`, `wires.meters`, `notes.send`, `notes.panic`)
/// can be answered during a long load (`control.h`'s `LoadWindow`).
/// Outside `LocalServer::poll`, or when nested inside an outer `load_window`, runs `work` directly.
pub fn load_window<R>(session: &mut Session, work: impl FnOnce() -> R) -> R {
    let shared = ACTIVE_SERVER.with(|cell| cell.borrow().clone());
    let Some(shared) = shared else { return work() };
    let (run_since, served) = {
        let mut s = lock_state(&shared.state);
        if s.window_active || s.runner_id.is_none() {
            return work();
        }
        s.window_active = true;
        (s.run_since, s.served)
    };
    struct WindowReset<'a>(&'a Shared);
    impl Drop for WindowReset<'_> {
        fn drop(&mut self) {
            lock_state(&self.0.state).window_active = false;
        }
    }
    let _reset = WindowReset(&shared);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let done_ref = &done;
        let shared_ref = &shared;
        scope.spawn(move || {
            let deadline = run_since + TAKEOVER;
            if !served {
                while !done_ref.load(Ordering::Acquire) {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    std::thread::sleep((deadline - now).min(Duration::from_millis(2)));
                }
            }
            while !done_ref.load(Ordering::Acquire) {
                let mut fds = {
                    let mut s = lock_state(&shared_ref.state);
                    if s.runner_id.is_none() {
                        break;
                    }
                    s.serve_helper(Some(session));
                    s.helper_poll_fds()
                };
                if !done_ref.load(Ordering::Acquire) {
                    poll_or_sleep(&mut fds, 2);
                }
            }
        });
        struct DoneGuard<'a>(&'a AtomicBool);
        impl Drop for DoneGuard<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let _done_guard = DoneGuard(&done);
        work()
    })
}

/// Sends a notification now, from within the request running on this (control) thread, to every connection following
/// `status`: the one that asked as well, before its reply. It never waits: what a socket does not take goes out as ever.
pub(crate) fn notify_status_followers(method: &str, params: &str) {
    let Some(shared) = ACTIVE_SERVER.with(|cell| cell.borrow().clone()) else { return };
    let mut s = lock_state(&shared.state);
    let (runner, runner_follows) = (s.runner_id, s.runner_follows);
    for p in &mut s.peers {
        let follows = if Some(p.id) == runner { runner_follows } else { p.rpc.as_ref().is_some_and(JsonRpc::follows_status) };
        if !follows || !p.stream.is_open() {
            continue;
        }
        p.notice(method, params, "");
        if p.queue_notices().and_then(|()| p.stream.flush()).is_err() {
            p.stream.close();
        }
    }
}

/// What the watcher looks at next, and whether `poll` ran since its last wake.
struct Watched {
    fds: Vec<PollFd>,
    armed: bool,
    stopping: bool,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// `LocalServer::watch`'s thread: it waits on what poll() left to look at and on the signal pair, which poll() writes
/// when that set changed under it.
struct Watch {
    shared: Arc<(Mutex<Watched>, Condvar)>,
    signal: UnixStream,
    wake: Wake,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    fn run(shared: &(Mutex<Watched>, Condvar), signaled: &UnixStream, wake: &Wake) {
        loop {
            let mut fds = {
                let mut w = lock(&shared.0);
                while !w.armed && !w.stopping {
                    w = shared.1.wait(w).unwrap_or_else(PoisonError::into_inner);
                }
                if w.stopping {
                    return;
                }
                w.fds.clone()
            };
            fds.push(PollFd::new(sys::raw(signaled), POLLIN));
            if sys::poll(&mut fds, -1).is_err() {
                continue; // EINTR
            }
            if fds.last().is_some_and(|p| p.revents != 0) {
                let mut drain = [0u8; 64];
                let mut signaled = signaled;
                while signaled.read(&mut drain).is_ok_and(|n| n > 0) {}
                continue; // the set changed: look again
            }
            lock(&shared.0).armed = false;
            wake();
        }
    }

    fn signal(&self) {
        let _ = sys::send(&self.signal, &[0]); // a full pair has a byte to read already
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        lock(&self.shared.0).stopping = true;
        self.shared.1.notify_one();
        self.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn help(shared: &Shared) {
    loop {
        let seen = {
            let mut g = lock_run(&shared.run.0);
            while !g.stopping && !g.running {
                g = shared.run.1.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
            if g.stopping {
                return;
            }
            g.started
        };
        std::thread::sleep(TAKEOVER);
        loop {
            {
                let g = lock_run(&shared.run.0);
                if g.stopping || !g.running || g.started != seen {
                    break;
                }
            }
            let mut fds = {
                let mut s = lock_state(&shared.state);
                if s.runner_id.is_none() {
                    break;
                }
                if !s.window_active {
                    s.serve_helper(None);
                }
                s.helper_poll_fds()
            };
            poll_or_sleep(&mut fds, 5);
        }
    }
}

/// Unix-domain stream transport for JSON-RPC (Winsock's AF_UNIX on Windows). It belongs to the control thread: `poll`
/// never waits, and neither audio nor MIDI callbacks call it.
pub struct LocalServer {
    shared: Arc<Shared>,
    helper: Option<JoinHandle<()>>,
    watch: Option<Watch>,
}

impl Default for LocalServer {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalServer {
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(ServerState::default()),
            run: (Mutex::new(RunSignal { started: 0, running: false, stopping: false }), Condvar::new()),
        });
        let helper_shared = shared.clone();
        let helper = std::thread::Builder::new().name("oscairn-helper".into()).spawn(move || {
            unlock_stack();
            help(&helper_shared)
        });
        let helper = helper.ok();
        LocalServer { shared, helper, watch: None }
    }

    /// The parent folder must be owned by this user and private (0700; on Windows a DACL that allows only this user and
    /// SYSTEM). Never replaces an existing endpoint. The socket is 0600 (the same DACL); no TCP listener exists.
    pub fn listen(&mut self, path: &Path) -> Result<(), ListenError> {
        let mut s = lock_state(&self.shared.state);
        if s.listener.is_some() || s.path.is_some() {
            return Err(ListenError::Failed(io::Error::other("Local server already bound")));
        }
        let (listener, identity) = local::listen(path)?;
        s.listener = Some(listener);
        s.endpoint = identity;
        s.path = Some(path.to_owned());
        Ok(())
    }

    /// A connection made elsewhere (socket activation, a test's pair); refused past the client limit.
    pub fn adopt(&mut self, socket: UnixStream) -> bool {
        let mut s = lock_state(&self.shared.state);
        if s.trusted_count() >= MAX_CLIENTS {
            return false;
        }
        match Stream::new(socket) {
            Ok(stream) => {
                let id = s.next_peer;
                s.next_peer = s.next_peer.saturating_add(1);
                s.peers.push(Peer::new(id, stream));
                true
            }
            Err(_) => false,
        }
    }

    pub fn clients(&self) -> usize {
        lock_state(&self.shared.state).peers.len()
    }

    /// A managed engine may stop: a UI attached and every attached UI has released it (quit normally).
    /// One that left without releasing (a crash) keeps the engine until a UI attaches again or the last
    /// window still open quits normally.
    pub fn released(&self) -> bool {
        let s = lock_state(&self.shared.state);
        s.ever_attached
            && !s.abandoned
            && !s.peers.iter().any(|p| p.rpc.as_ref().is_some_and(|r| r.attached() && !r.released()))
    }

    /// Answer as soon as a request arrives: a thread of the server's own waits on the sockets and calls `wake` (on that
    /// thread) when the listener or a client has something for poll(), or a reply held back by a full socket can go on.
    /// It calls it once, then waits for the next poll() before it looks again, so nothing spins; `wake` should get the
    /// control thread to call poll() soon, and must not call it itself. Call once, after listen() and before any poll()
    /// it should cover.
    pub fn watch(&mut self, wake: impl Fn() + Send + Sync + 'static) -> io::Result<()> {
        if self.watch.is_some() {
            return Err(io::Error::other("Local server already watched"));
        }
        let (signaled, signal) = local::socket_pair()?;
        signaled.set_nonblocking(true)?;
        signal.set_nonblocking(true)?;
        let (fds, armed) = {
            let s = lock_state(&self.shared.state);
            let fds = s.listener.iter().map(|l| PollFd::new(sys::raw(l), POLLIN)).collect();
            (fds, s.listener.is_some())
        };
        let shared = Arc::new((Mutex::new(Watched { fds, armed, stopping: false }), Condvar::new()));
        let wake: Wake = Arc::new(wake);
        let (s, w) = (shared.clone(), wake.clone());
        let thread = std::thread::Builder::new().name("oscairn-watch".into()).spawn(move || {
            unlock_stack();
            Watch::run(&s, &signaled, &w)
        })?;
        self.watch = Some(Watch { shared, signal, wake, thread: Some(thread) });
        Ok(())
    }

    fn run_one(&self, session: &mut Session, peer_id: u64, line: &[u8]) -> Option<String> {
        let mut rpc = {
            let mut s = lock_state(&self.shared.state);
            let rpc = s.peer_by_id_mut(peer_id).and_then(|p| p.rpc.take())?;
            s.runner_id = Some(peer_id);
            s.runner_follows = rpc.follows_status();
            s.run_line.clear();
            s.run_line.extend_from_slice(line);
            s.run_since = Instant::now();
            s.run_sequence = session.change_sequence();
            s.served = false;
            {
                let mut g = lock_run(&self.shared.run.0);
                g.started = g.started.wrapping_add(1);
                g.running = true;
            }
            self.shared.run.1.notify_one();
            rpc
        };
        let (perms, node) = (rpc.permissions(), rpc.node());
        struct RunEnd<'a>(&'a Shared);
        impl Drop for RunEnd<'_> {
            fn drop(&mut self) {
                lock_run(&self.0.run.0).running = false;
            }
        }
        let prev_active = ACTIVE_SERVER.with(|cell| cell.borrow_mut().replace(self.shared.clone()));
        let _active_guard = ActiveServerGuard(prev_active);
        let reply = {
            let _end = RunEnd(&self.shared);
            #[cfg(test)]
            DISPATCH_HOOK.with(|cell| {
                if let Some(hook) = cell.borrow_mut().as_mut() {
                    hook(session, line);
                }
            });
            let mut relay = SharedRelay { shared: &self.shared, peer_id, perms, node };
            rpc.dispatch_with_relay(session, line, Some(&mut relay))
        };
        let mut s = lock_state(&self.shared.state);
        s.runner_id = None;
        s.run_line.clear();
        if let Some(peer) = s.peer_by_id_mut(peer_id) {
            peer.rpc = Some(rpc);
        }
        if s.served {
            let ms = s.run_since.elapsed().as_millis();
            let method = s.run_method.clone();
            let refused = std::mem::take(&mut s.refused);
            let now = s.clock();
            let params = format!(r#"{{"busy":false,"method":{},"ms":{ms}}}"#, json::quote(&method));
            let app = s.peer_by_id(peer_id).map(|p| p.app.clone()).unwrap_or_default();
            if !app.is_empty() && !refused.is_empty() {
                s.yield_app_costly_until = Some(Instant::now() + TAKEOVER);
            }
            let state = &mut *s;
            for p in state.peers.iter_mut().chain(state.joining.iter_mut()) {
                if refused.contains(&p.id) {
                    p.notice("engine.busy", &params, "");
                }
                if p.silent_since != 0 {
                    p.silent_since = now;
                }
                p.held = false;
            }
            s.served = false;
        }
        reply
    }

    /// The connections' requests answered, at most MAX_REQUESTS_PER_TICK each, then what changed sent to every client: a
    /// request one client made reaches the others in this poll. A client that fails (an oversized line, a full queue, a
    /// write to a closed socket) is closed alone.
    pub fn poll(&mut self, session: &mut Session, now: u64) {
        let let_go_shared = self.shared.clone();
        let running_shared = self.shared.clone();
        let (prev_let_go, prev_running) = session.swap_app_callbacks(
            Some(Box::new(move |app: &str| lock_state(&let_go_shared.state).let_go(app))),
            Some(Box::new(move |app: &str| lock_state(&running_shared.state).is_app_running(app))),
        );
        self.poll_inner(session, now);
        session.on_app_let_go(prev_let_go);
        session.on_app_running(prev_running);
    }

    fn poll_inner(&mut self, session: &mut Session, now: u64) {
        let (trusted_ids, app_ids) = {
            let mut s = lock_state(&self.shared.state);
            s.host_now = now;
            s.host_at = Instant::now();
            s.accept(false);
            let trusted: Vec<u64> = s.peers.iter().filter(|p| p.app.is_empty()).map(|p| p.id).collect();
            let apps: Vec<u64> = s.peers.iter().filter(|p| !p.app.is_empty()).map(|p| p.id).collect();
            (trusted, apps)
        };
        let mut ran_expensive = BTreeSet::new(); // local_socket.cpp:674-675: one expensive app request per tick
        // Trusted clients run before apps, matching C++.
        for peer_id in trusted_ids.into_iter().chain(app_ids) {
            let mut requests = 0usize;
            let mut reads = 0usize;
            while requests < MAX_REQUESTS_PER_TICK {
                let next = {
                    let mut s = lock_state(&self.shared.state);
                    let Some(peer) = s.peers.iter_mut().find(|p| p.id == peer_id) else { break };
                    if !peer.stream.is_open() {
                        break;
                    }
                    if let Some(line) = peer.stream.line() {
                        Ok(Some(line))
                    } else if reads >= 16 {
                        Ok(None)
                    } else {
                        reads += 1;
                        match peer.stream.read(MAX_MESSAGE_BYTES + 1) {
                            Ok(true) => continue,
                            Ok(false) => Ok(None),
                            Err(e) => Err(e),
                        }
                    }
                };
                let line = match next {
                    Ok(Some(line)) => line,
                    Ok(None) => break,
                    Err(_) => {
                        if let Some(peer) = lock_state(&self.shared.state).peers.iter_mut().find(|p| p.id == peer_id) {
                            peer.stream.close();
                        }
                        break;
                    }
                };
                if line.len() > MAX_MESSAGE_BYTES {
                    if let Some(peer) = lock_state(&self.shared.state).peers.iter_mut().find(|p| p.id == peer_id) {
                        peer.stream.close();
                    }
                    break;
                }
                let mut expensive = false;
                let app = lock_state(&self.shared.state).peers.iter().find(|p| p.id == peer_id).map(|p| p.app.clone()).unwrap_or_default();
                if !app.is_empty() {
                    let defer = {
                        let s = lock_state(&self.shared.state);
                        s.yield_app_costly_until.is_some_and(|until| Instant::now() < until) || ran_expensive.contains(&app)
                    };
                    let mut s = lock_state(&self.shared.state);
                    match s.over_budget(peer_id, &line, defer) {
                        Ok(BudgetDecision::Run { expensive: e, deferred }) => {
                            expensive = e;
                            if deferred {
                                if let Some(peer) = s.peers.iter_mut().find(|p| p.id == peer_id) {
                                    let mut restored = Vec::with_capacity(line.len() + 1 + peer.stream.input.len());
                                    restored.extend_from_slice(&line);
                                    restored.push(b'\n');
                                    restored.extend_from_slice(&peer.stream.input);
                                    peer.stream.input = restored;
                                }
                                break;
                            }
                        }
                        Ok(BudgetDecision::Refuse { reply, .. }) => {
                            if s.answer_peer(peer_id, reply.as_deref()).is_err() {
                                if let Some(peer) = s.peers.iter_mut().find(|p| p.id == peer_id) {
                                    peer.stream.close();
                                }
                                break;
                            }
                            if let Some(peer) = s.peers.iter_mut().find(|p| p.id == peer_id) {
                                peer.spoke = true;
                            }
                            requests += 1;
                            continue;
                        }
                        Err(_) => {
                            if let Some(peer) = s.peers.iter_mut().find(|p| p.id == peer_id) {
                                peer.stream.close();
                            }
                            break;
                        }
                    }
                }
                let (was_attached, was_released) = {
                    let s = lock_state(&self.shared.state);
                    s.peers
                        .iter()
                        .find(|p| p.id == peer_id)
                        .and_then(|p| p.rpc.as_ref())
                        .map_or((false, false), |r| (r.attached(), r.released()))
                };
                let reply = self.run_one(session, peer_id, &line);
                let mut s = lock_state(&self.shared.state);
                if s.answer_peer(peer_id, reply.as_deref()).is_err() {
                    if let Some(peer) = s.peers.iter_mut().find(|p| p.id == peer_id) {
                        peer.stream.close();
                    }
                    break;
                }
                let (now_attached, now_released) = s
                    .peers
                    .iter()
                    .find(|p| p.id == peer_id)
                    .and_then(|p| p.rpc.as_ref())
                    .map_or((false, false), |r| (r.attached(), r.released()));
                if !was_attached && now_attached {
                    s.ever_attached = true;
                    s.abandoned = false;
                }
                if !was_released
                    && now_released
                    && !s.peers.iter().any(|p| p.id != peer_id && p.rpc.as_ref().is_some_and(|r| r.attached() && !r.released()))
                {
                    s.abandoned = false;
                }
                if let Some(peer) = s.peers.iter_mut().find(|p| p.id == peer_id) {
                    peer.spoke = true;
                }
                if app.is_empty() {
                    s.yield_app_costly_until = None;
                } else if expensive {
                    ran_expensive.insert(app.clone());
                }
                requests += 1;
                if expensive {
                    break;
                }
            }
        }
        let (closed_apps, ended_apps, watch_update) = {
            let mut s = lock_state(&self.shared.state);
            let joining = std::mem::take(&mut s.joining);
            s.peers.extend(joining);
            #[cfg(unix)]
            for peer in &mut s.peers {
                if peer.kept.is_some() {
                    if peer.kept_since == 0 {
                        peer.kept_since = now;
                    } else if peer.spoke || now < peer.kept_since || now - peer.kept_since >= KEPT_FD_GRACE_NS {
                        peer.kept = None;
                    }
                }
            }
            s.advance_endings();
            let clock_now = s.clock();
            s.heartbeat(clock_now);
            let mut more = false;
            for peer in &mut s.peers {
                if !peer.stream.is_open() {
                    continue;
                }
                let mut send = || -> io::Result<bool> {
                    peer.queue_notices()?;
                    if !peer.stream.eof {
                        if let Some(rpc) = peer.rpc.as_mut() {
                            for notice in rpc.notifications(session, now) {
                                peer.stream.queue(notice.as_bytes())?;
                            }
                        }
                    }
                    peer.stream.flush()?;
                    let lines = peer.stream.has_line();
                    if peer.stream.eof && !lines && peer.stream.output.is_empty() {
                        peer.stream.close();
                    }
                    Ok(lines)
                };
                match send() {
                    Ok(lines) => more |= lines,
                    Err(_) => peer.stream.close(),
                }
            }
            let closed_ids: Vec<u64> = s.peers.iter().filter(|p| !p.stream.is_open()).map(|p| p.id).collect();
            if s.peers.iter().any(|peer| !peer.stream.is_open() && peer.rpc.as_ref().is_some_and(|r| r.attached() && !r.released())) {
                s.abandoned = true;
            }
            if !closed_ids.is_empty() {
                let mut cancel_notices = Vec::new();
                s.requests.retain(|&req_id, pending| {
                    if closed_ids.contains(&pending.answerer) {
                        cancel_notices.push((pending.asker, req_id));
                        false
                    } else {
                        !closed_ids.contains(&pending.asker)
                    }
                });
                for (asker_id, req_id) in cancel_notices {
                    if let Some(asker) = s.peer_by_id_mut(asker_id).filter(|p| p.stream.is_open()) {
                        asker.notice("apps.answered", &format!(r#"{{"request":{req_id},"result":""}}"#), "");
                    }
                }
                for rpc in s.peers.iter_mut().filter(|p| !p.stream.is_open()).filter_map(|p| p.rpc.as_mut()) {
                    rpc.let_go(session);
                }
                let gone = s.clock();
                let mut new_apps_gone = Vec::new();
                let mut new_launches_gone = Vec::new();
                for peer in &s.peers {
                    if !peer.stream.is_open() {
                        if !peer.app.is_empty() {
                            new_apps_gone.push(peer.app.clone());
                        }
                        if let Some(rpc) = peer.rpc.as_ref() {
                            new_launches_gone.extend(rpc.launched().iter().cloned());
                        }
                    }
                }
                for app in new_apps_gone {
                    s.apps_gone.entry(app).or_insert(gone);
                }
                for app in new_launches_gone {
                    s.launches_gone.entry(app).or_insert(gone);
                }
                s.peers.retain(|p| p.stream.is_open());
            }
            let gone = s.clock();
            let mut closed_apps = Vec::new();
            let ServerState { apps_gone, launches_gone, peers, joining, .. } = &mut *s;
            ServerState::collect_expired(apps_gone, peers, joining, false, gone, &mut closed_apps);
            ServerState::collect_expired(launches_gone, peers, joining, true, gone, &mut closed_apps);
            let ended_apps = std::mem::take(&mut s.ended);
            let watch_update = if self.watch.is_some() {
                let mut fds: Vec<PollFd> = s.listener.iter().map(|l| PollFd::new(sys::raw(l), POLLIN)).collect();
                for peer in &s.peers {
                    let st = &peer.stream;
                    let events = if st.eof { 0 } else { POLLIN } | if st.output.is_empty() { 0 } else { POLLOUT };
                    if let (true, Some(raw)) = (events != 0, st.raw()) {
                        fds.push(PollFd::new(raw, events));
                    }
                }
                Some((fds, more))
            } else {
                None
            };
            (closed_apps, ended_apps, watch_update)
        };
        for app in closed_apps {
            session.app_closed(&app);
        }
        for app in ended_apps {
            session.app_ended(&app);
        }
        if let (Some(w), Some((fds, more))) = (&self.watch, watch_update) {
            let changed = {
                let mut watched = lock(&w.shared.0);
                let changed = watched.fds != fds;
                watched.fds = fds;
                watched.armed = true;
                changed
            };
            w.shared.1.notify_one();
            if changed {
                w.signal();
            }
            if more {
                (w.wake)();
            }
        }
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        {
            let mut g = lock_run(&self.shared.run.0);
            g.stopping = true;
        }
        self.shared.run.1.notify_one();
        if let Some(helper) = self.helper.take() {
            let _ = helper.join();
        }
        self.watch = None; // before the sockets it watches close
        let mut s = lock_state(&self.shared.state);
        s.listener = None;
        if let Some(path) = &s.path {
            local::remove_endpoint(path, &s.endpoint);
        }
    }
}

/// The resync a reader that fell behind gets in place of the notifications it lost.
const RESYNC: &str = r#"{"jsonrpc":"2.0","method":"session.resync","params":{"topic":"all"}}"#;

fn failure(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

/// A line from the server checked as a JSON-RPC 2.0 response or notification, and parsed.
fn frame(line: &[u8]) -> io::Result<Value> {
    let (mut depth, mut quoted, mut escaped) = (0, false, false);
    for &c in line {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                quoted = false;
            }
        } else if c == b'"' {
            quoted = true;
        } else if c == b'[' || c == b'{' {
            depth += 1;
            if depth > MAX_DEPTH {
                return Err(failure("Local RPC reply nesting limit"));
            }
        } else if (c == b']' || c == b'}') && depth > 0 {
            depth -= 1;
        }
    }
    let doc = json::parse(line).filter(|d| matches!(d, Value::Object(_))).ok_or_else(|| failure("Malformed local RPC response"))?;
    match doc.member("jsonrpc") {
        Some(Value::String(v)) if v == "2.0" => {}
        Some(Value::String(_)) => return Err(failure("Unsupported RPC version")),
        _ => return Err(failure("Missing RPC version")),
    }
    if let Value::Object(members) = &doc {
        if members.iter().enumerate().any(|(i, (name, _))| members.iter().take(i).any(|(seen, _)| seen == name)) {
            return Err(failure("Duplicate RPC envelope field"));
        }
    }
    let (method, result, error) = (doc.member("method"), doc.member("result"), doc.member("error"));
    if doc.member("id").is_some() {
        if method.is_some() || result.is_some() == error.is_some() {
            return Err(failure("Malformed RPC response envelope"));
        }
    } else if !matches!(method, Some(Value::String(_))) || result.is_some() || error.is_some() {
        return Err(failure("Malformed RPC notification envelope"));
    }
    Ok(doc)
}

fn id_of(doc: &Value) -> io::Result<Option<u64>> {
    match doc.member("id") {
        None => Ok(None),
        Some(Value::Number(n)) => n.parse().map(Some).map_err(|_| failure("Unexpected RPC response ID")),
        Some(_) => Err(failure("Unexpected RPC response ID")),
    }
}

fn not_connected() -> io::Error {
    io::Error::new(ErrorKind::NotConnected, "Local RPC is not connected")
}

/// The waits so far (`call` and `wait`, each one), and the time spent in them: what a UI thread using this client has
/// sat in the socket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Waits {
    pub count: u64,
    pub time: Duration,
}

/// Single-threaded local JSON-RPC client. Synchronous calls have bounded waits; use on a UI or control worker, never on
/// audio. No automatic command replay.
#[derive(Debug)]
pub struct LocalClient {
    stream: Option<Stream>,
    next_id: u64,
    messages: VecDeque<String>,
    message_bytes: usize,
    notices: usize,            // the notifications among messages
    unanswered: BTreeSet<u64>, // requests sent whose replies have not arrived
    abandoned: BTreeSet<u64>,  // of those, waits that timed out: their replies are dropped
    waits: Waits,
}

impl Default for LocalClient {
    fn default() -> Self {
        LocalClient {
            stream: None,
            next_id: 1,
            messages: VecDeque::new(),
            message_bytes: 0,
            notices: 0,
            unanswered: BTreeSet::new(),
            abandoned: BTreeSet::new(),
            waits: Waits::default(),
        }
    }
}

impl LocalClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn connect(&mut self, path: &Path) -> io::Result<()> {
        self.disconnect();
        self.adopt(local::connect(path)?)
    }

    /// Takes the connection; drops the one before.
    pub fn adopt(&mut self, socket: UnixStream) -> io::Result<()> {
        self.disconnect();
        self.stream = Some(Stream::with_descriptors(socket, true)?);
        Ok(())
    }

    /// A descriptor that arrived with what was read (`apps.connect`'s connection), if any.
    /// Always `None` on non-Unix platforms (`apps.connect` is refused there).
    pub fn take_descriptor(&mut self) -> Option<UnixStream> {
        self.stream.as_mut().and_then(Stream::take_descriptor)
    }

    pub fn disconnect(&mut self) {
        self.stream = None;
        self.messages.clear();
        self.message_bytes = 0;
        self.notices = 0;
        self.unanswered.clear();
        self.abandoned.clear();
    }

    pub fn connected(&self) -> bool {
        self.stream.as_ref().is_some_and(|s| !s.eof)
    }

    pub fn waits(&self) -> Waits {
        self.waits
    }

    fn receive(&mut self) -> io::Result<()> {
        let stream = self.stream.as_mut().ok_or_else(not_connected)?;
        let mut reads = 0;
        loop {
            let Some(line) = stream.line() else {
                if reads >= 16 || !stream.read(MAX_QUEUED_BYTES)? {
                    break;
                }
                reads += 1;
                continue;
            };
            let id = id_of(&frame(&line)?)?;
            if let Some(id) = id {
                if !self.unanswered.remove(&id) {
                    return Err(failure("Mismatched RPC response ID"));
                }
                if self.abandoned.remove(&id) {
                    continue;
                }
            }
            let line = String::from_utf8(line).map_err(|_| failure("Malformed local RPC response"))?;
            // Replies to requests sent without waiting count only against the byte bound.
            if (id.is_none() && self.notices >= 128) || line.len() > MAX_QUEUED_BYTES - self.message_bytes {
                // A reader that falls behind loses intermediate state, not its connection: queued notifications
                // collapse into one resync; replies are never dropped.
                let mut dropped = 0;
                self.messages.retain(|m| {
                    let reply = frame(m.as_bytes()).is_ok_and(|d| d.member("id").is_some());
                    dropped += if reply { 0 } else { m.len() };
                    reply
                });
                self.message_bytes = self.message_bytes - dropped + RESYNC.len();
                self.messages.push_back(RESYNC.to_owned());
                self.notices = 1;
                if id.is_none() {
                    continue;
                }
                if line.len() > MAX_QUEUED_BYTES.saturating_sub(self.message_bytes) {
                    return Err(failure("Local RPC receive queue full"));
                }
            }
            if id.is_none() {
                self.notices += 1;
            }
            self.message_bytes += line.len();
            self.messages.push_back(line);
        }
        if stream.eof && self.messages.is_empty() {
            return Err(io::Error::new(ErrorKind::ConnectionAborted, "Local RPC disconnected"));
        }
        Ok(())
    }

    /// Receive notifications without waiting. A bounded notification queue overflows into one resync, never by silently
    /// dropping updates; a failure closes the connection.
    pub fn poll(&mut self) -> io::Result<()> {
        self.receive().inspect_err(|_| self.disconnect())
    }

    pub fn take_notifications(&mut self) -> Vec<String> {
        self.message_bytes = 0;
        self.notices = 0;
        self.messages.drain(..).collect()
    }

    /// `params` must be an encoded JSON object. Returns the complete response, RPC errors included. A timeout
    /// (`ErrorKind::TimedOut`) keeps the connection (slow is not gone; the reply, should it come, is dropped); a
    /// disconnect, or a request not wholly sent, closes it. Either way a sent mutation may have applied, so callers must
    /// read the state again, never replay it.
    pub fn call(&mut self, method: &str, params: &str, timeout: Duration) -> io::Result<String> {
        let deadline = Instant::now() + timeout;
        let id = self.send(method, params, timeout)?;
        self.wait(id, deadline.saturating_duration_since(Instant::now()))
    }

    /// `call` in two halves: this writes the request without waiting for its reply and returns its ID; `wait` gives that
    /// reply. The server answers in order, so a request sent later never overtakes one sent earlier. A reply nobody waits
    /// for comes out of `take_notifications` with the notifications, in the order it arrived.
    pub fn send(&mut self, method: &str, params: &str, timeout: Duration) -> io::Result<u64> {
        if self.stream.is_none() {
            return Err(not_connected());
        }
        // Bound and frame params here; the server performs full JSON validation and this never rewrites them.
        if params.len() > MAX_MESSAGE_BYTES || params.contains(['\n', '\r']) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "Local RPC params must be a bounded single-line JSON object"));
        }
        let id = self.next_id;
        self.next_id += 1;
        let request = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":{},"params":{params}}}"#, json::quote(method));
        if request.len() > MAX_MESSAGE_BYTES {
            return Err(io::Error::new(ErrorKind::InvalidInput, "Local RPC request too large"));
        }
        let deadline = Instant::now() + timeout;
        let sent = (|| -> io::Result<()> {
            let stream = self.stream.as_mut().ok_or_else(not_connected)?;
            stream.queue(request.as_bytes())?;
            self.unanswered.insert(id);
            while !stream.output.is_empty() {
                stream.flush()?;
                if let (false, Some(raw)) = (stream.output.is_empty(), stream.raw()) {
                    local::wait_for(raw, POLLOUT, deadline)?;
                }
            }
            Ok(())
        })();
        sent.inspect_err(|_| self.disconnect()).map(|()| id)
    }

    pub fn wait(&mut self, id: u64, timeout: Duration) -> io::Result<String> {
        let raw = self.stream.as_ref().and_then(Stream::raw).ok_or_else(not_connected)?;
        let began = Instant::now();
        let deadline = began + timeout;
        let result = loop {
            if let Err(e) = self.receive() {
                break Err(e);
            }
            // Replies to earlier requests sent without waiting stay queued, in order.
            let at = self.messages.iter().position(|m| frame(m.as_bytes()).and_then(|d| id_of(&d)).is_ok_and(|n| n == Some(id)));
            if let Some(reply) = at.and_then(|at| self.messages.remove(at)) {
                self.message_bytes -= reply.len();
                break Ok(reply);
            }
            if let Err(e) = local::wait_for(raw, POLLIN, deadline) {
                break Err(e);
            }
        };
        self.waits.count += 1;
        self.waits.time += began.elapsed();
        match result {
            // Slow is not gone: the connection stays, and the reply, should it come, is dropped.
            Err(e) if e.kind() == ErrorKind::TimedOut => {
                self.abandoned.insert(id);
                Err(e)
            }
            Err(e) => {
                self.disconnect();
                Err(e)
            }
            ok => ok,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    //! The transport cases of tests/local_socket.cpp: framing, oversized lines, half-close, backpressure, the client
    //! limit, the per-tick limit, the client's failures, the path policy, a named endpoint, and the watcher.
    use super::*;
    use crate::local_transport::tests::{present, refused, Folder};
    use std::io::Write;

    const SECOND: Duration = Duration::from_secs(if cfg!(feature = "sanitized") { 20 } else { 1 }); // slowed several times over
    const HELLO: &str = r#"{"jsonrpc":"2.0","id":1,"method":"session.hello"}"#;

    fn session() -> Session {
        Session::new(48000.0, 64).unwrap()
    }

    /// A raw end for a test to write and read by hand, nonblocking as the C++ test's pair.
    fn pair() -> (UnixStream, UnixStream) {
        let (a, b) = local::socket_pair().unwrap();
        b.set_nonblocking(true).unwrap();
        (a, b)
    }

    fn send(mut socket: &UnixStream, data: &[u8]) -> usize {
        socket.write(data).unwrap_or(0)
    }

    fn read(mut socket: &UnixStream) -> String {
        let mut out = Vec::new();
        let mut buffer = [0u8; 8192];
        while let Ok(n @ 1..) = socket.read(&mut buffer) {
            out.extend_from_slice(&buffer[..n]);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// The server polled on this thread while `action` runs as a client on another.
    fn client_while_polling(server: &mut LocalServer, session: &mut Session, action: impl FnOnce() + Send) {
        std::thread::scope(|scope| {
            let client = scope.spawn(action);
            while !client.is_finished() {
                server.poll(session, 0);
                std::thread::yield_now();
            }
            client.join().unwrap();
        });
    }

    #[test]
    fn framing() {
        let (mut server, mut s) = (LocalServer::new(), session());
        let (end, fd) = pair();
        assert!(server.adopt(end));
        let request = r#"{"jsonrpc":"2.0","id":"🎹","method":"session.hello"}"#;
        assert_eq!(send(&fd, &request.as_bytes()[..32]), 32);
        server.poll(&mut s, 0);
        assert!(read(&fd).is_empty(), "a partial request is not run");
        let tail = [&request.as_bytes()[32..], b"\r\n{broken\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"session.hello\"}\n"].concat();
        assert_eq!(send(&fd, &tail), tail.len());
        server.poll(&mut s, 0);
        let replies = read(&fd);
        assert!(
            replies.contains("🎹") && replies.contains("-32700") && replies.contains(r#""id":2"#),
            "framing keeps IDs and a parse error is its line's alone: {replies}"
        );
        assert_eq!(replies.lines().count(), 3, "one answer a line, a CR before the newline kept in its request");
        drop(fd);
        server.poll(&mut s, 0);
        assert_eq!(server.clients(), 0, "a disconnect is collected");

        // Past the line limit without a newline: the client is closed, unanswered.
        let (end, fd) = pair();
        server.adopt(end);
        let oversized = vec![b' '; MAX_MESSAGE_BYTES + 2];
        let mut written = 0;
        for _ in 0..100 {
            if server.clients() == 0 {
                break;
            }
            written += send(&fd, &oversized[written..]);
            server.poll(&mut s, 0);
        }
        assert_eq!(server.clients(), 0, "an oversized unterminated line disconnects");

        // The limit itself: a line of MAX_MESSAGE_BYTES is answered, one byte more closes the connection.
        for (extra, answered) in [(0, true), (1, false)] {
            let (end, fd) = pair();
            server.adopt(end);
            let head = r#"{"jsonrpc":"2.0","id":3,"method":"session.hello","params":{"x":""#;
            let line = format!("{head}{}\"}}}}\n", "a".repeat(MAX_MESSAGE_BYTES + extra - head.len() - 3));
            assert_eq!(line.len(), MAX_MESSAGE_BYTES + extra + 1);
            let (mut written, mut reply) = (0, String::new());
            for _ in 0..100 {
                written += send(&fd, &line.as_bytes()[written..]);
                server.poll(&mut s, 0);
                reply += &read(&fd);
                if reply.contains('\n') || server.clients() == 0 {
                    break;
                }
            }
            assert_eq!(reply.contains(r#""id":3,"error":{"code":-32602"#), answered, "a line of {} bytes: {reply:.200}", line.len() - 1);
            assert_eq!(server.clients(), usize::from(answered));
            drop(fd);
            server.poll(&mut s, 0);
        }

        // The end of a write-half: what was asked before it is answered.
        let (end, fd) = pair();
        server.adopt(end);
        send(&fd, format!(r#"{{"jsonrpc":"2.0","id":3,"method":"session.hello"}}{}"#, "\n").as_bytes());
        fd.shutdown(std::net::Shutdown::Write).unwrap();
        server.poll(&mut s, 0);
        assert!(read(&fd).contains(r#""id":3"#), "a write half-close drains the response");
        server.poll(&mut s, 0);
        assert_eq!(server.clients(), 0, "and the connection is collected");
    }

    #[test]
    fn requests_per_tick() {
        let (mut server, mut s) = (LocalServer::new(), session());
        let (end, fd) = pair();
        server.adopt(end);
        let burst: String = (1..=MAX_REQUESTS_PER_TICK + 4).map(|id| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"no.such"}}{}"#, "\n")).collect();
        assert_eq!(send(&fd, burst.as_bytes()), burst.len());
        server.poll(&mut s, 0);
        assert_eq!(read(&fd).lines().count(), MAX_REQUESTS_PER_TICK, "one poll answers a client's first MAX_REQUESTS_PER_TICK");
        server.poll(&mut s, 0);
        assert_eq!(read(&fd).lines().count(), 4, "and the next the rest");
    }

    // A UI that dies with a key of its on-screen piano held sends no note off: its connection's end is the release.
    #[test]
    fn a_client_gone_lets_go_of_its_notes() {
        let (mut server, mut s) = (LocalServer::new(), session());
        let mut audio = s.take_audio().unwrap();
        let mut block = || {
            let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
            assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64));
        };
        let ((gone_end, gone), (stays_end, stays)) = (pair(), pair());
        server.adopt(gone_end);
        server.adopt(stays_end);
        let note = |id: u32, on: bool, key: u32| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"notes.send","params":{{"on":{on},"key":{key}}}}}{}"#, "\n");
        send(&gone, (note(1, true, 60) + &note(2, true, 62) + &note(3, false, 62)).as_bytes());
        send(&stays, note(1, true, 64).as_bytes());
        server.poll(&mut s, 0);
        block();
        assert_eq!(s.held_notes(), [(0, vec![60, 64])]);
        drop(gone);
        server.poll(&mut s, 0);
        block();
        assert_eq!((server.clients(), s.held_notes()), (1, vec![(0, vec![64])]), "its held key is let go, the other client's is not");
        drop(stays);
    }

    #[test]
    fn pressure() {
        let (mut server, mut s) = (LocalServer::new(), session());
        let ((slow_end, slow), (good_end, good)) = (pair(), pair());
        server.adopt(slow_end);
        server.adopt(good_end);
        let burst = format!("{HELLO}\n").repeat(16);
        for _ in 0..1000 {
            if server.clients() != 2 {
                break;
            }
            send(&slow, burst.as_bytes());
            server.poll(&mut s, 0);
        }
        assert_eq!(server.clients(), 1, "a slow reader is disconnected at the bounded output limit");
        send(&good, format!("{}\n", HELLO.replace(r#""id":1"#, r#""id":2"#)).as_bytes());
        server.poll(&mut s, 0);
        assert!(read(&good).contains(r#""id":2"#), "a slow reader does not block another client");
        drop((slow, good));
        server.poll(&mut s, 0);
        let mut clients = Vec::new();
        for _ in 0..MAX_CLIENTS {
            let (end, fd) = pair();
            assert!(server.adopt(end), "accepted within the limit");
            clients.push(fd);
        }
        let (excess, _fd) = pair();
        assert!(!server.adopt(excess), "the client count is bounded");
        drop(clients);
        server.poll(&mut s, 0);
        assert_eq!(server.clients(), 0, "all connections cleaned");
    }

    #[test]
    fn client_failures() {
        let (end, fd) = pair();
        let mut client = LocalClient::new();
        client.adopt(end).unwrap();
        let timed_out = client.call("session.hello", "{}", Duration::from_millis(10));
        assert!(timed_out.is_err_and(|e| e.kind() == ErrorKind::TimedOut) && client.connected(), "a timeout keeps the connection");
        let sent = read(&fd);
        assert!(sent.contains(r#""id":1,"#) && sent.find('\n') == Some(sent.len() - 1), "sent once, never replayed");
        send(&fd, b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n");
        for _ in 0..100 {
            client.poll().unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(client.take_notifications().is_empty() && client.connected(), "its late reply is dropped");

        let (end, fd) = pair();
        client.adopt(end).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while read(&fd).is_empty() {
                    std::thread::yield_now();
                }
                send(&fd, b"{\"jsonrpc\":\"2.0\",\"id\":999,\"result\":{}}\n");
            });
            assert!(client.call("session.hello", "{}", SECOND).is_err(), "a mismatched response fails the call");
        });
        assert!(!client.connected(), "and closes the connection");
        drop(fd);

        let (end, fd) = pair();
        client.adopt(end).unwrap();
        let reply = std::thread::scope(|scope| {
            scope.spawn(move || {
                while read(&fd).is_empty() {
                    std::thread::yield_now();
                }
                // IDs go on across reconnects; a failed call's is never used again.
                send(&fd, b"{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"ok\":true}}\n");
            });
            client.call("session.hello", "{}", SECOND)
        });
        assert!(reply.unwrap().contains(r#""ok":true"#), "a final response survives a simultaneous end");

        // Requests sent without waiting: a later call's wait leaves their replies queued, in order, for
        // take_notifications, and more of them than the notification bound is no overflow.
        let (end, fd) = pair();
        let mut pipelined = LocalClient::new();
        pipelined.adopt(end).unwrap();
        let last = std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut got = String::new();
                while got.matches('\n').count() < 201 {
                    got += &read(&fd);
                    std::thread::yield_now();
                }
                let replies: String = (1..=201).map(|id| format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"n\":{id}}}}}\n")).collect();
                let mut sent = 0;
                while sent < replies.len() {
                    sent += send(&fd, &replies.as_bytes()[sent..]);
                    std::thread::yield_now();
                }
            });
            for i in 1..=200 {
                assert_eq!(pipelined.send("transport.get", "{}", SECOND).unwrap(), i, "a request sent without waiting has the next ID");
            }
            pipelined.call("session.hello", "{}", SECOND).unwrap()
        });
        let queued = pipelined.take_notifications();
        assert!(
            last.contains(r#""n":201"#)
                && queued.len() == 200
                && queued[0].contains(r#""n":1}"#)
                && queued[199].contains(r#""n":200}"#)
                && pipelined.connected(),
            "replies not waited for stay queued in order, beyond the notification bound"
        );

        for invalid in [
            r#"{"jsonrpc":"1.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","method":17}"#,
        ] {
            let (end, fd) = pair();
            let mut fresh = LocalClient::new();
            fresh.adopt(end).unwrap();
            send(&fd, format!("{invalid}\n").as_bytes());
            assert!(fresh.poll().is_err() && !fresh.connected(), "an invalid server envelope closes the connection: {invalid}");
        }
    }

    #[test]
    fn notifications_overflow_into_resync() {
        // Notifications pile up while a client is busy; overflow becomes one resync, not a disconnect.
        let (end, fd) = pair();
        let mut client = LocalClient::new();
        client.adopt(end).unwrap();
        for i in 0..300 {
            send(&fd, format!("{{\"jsonrpc\":\"2.0\",\"method\":\"params.changed\",\"params\":{{\"n\":{i}}}}}\n").as_bytes());
            client.poll().unwrap();
        }
        let notices = client.take_notifications();
        assert!(notices.len() <= 128 && notices.iter().any(|n| n.contains("session.resync")), "overflow becomes resync");
        assert!(notices.last().unwrap().contains(r#""n":299"#), "and what came after it is kept");
        assert!(client.connected());
    }

    #[test]
    fn path_policy() {
        let folder = Folder::new();
        let rejected = |path: &Path| {
            assert!(refused(path), "an invalid endpoint is refused: {}", path.display());
            assert!(matches!(LocalServer::new().listen(path), Err(ListenError::Refused(_) | ListenError::Failed(_))));
        };
        rejected(Path::new("relative.sock"));
        rejected(&Path::new("/").join("a".repeat(200)));
        rejected(&folder.child("bad\0name"));
        rejected(&folder.child("missing").join("control.sock"));
        let occupied = folder.child("existing");
        std::fs::write(&occupied, "preserve me").unwrap();
        rejected(&occupied);
        assert_eq!(std::fs::read_to_string(&occupied).unwrap(), "preserve me", "an existing file is kept");
        #[cfg(unix)]
        {
            let link = folder.child("link");
            std::os::unix::fs::symlink(&occupied, &link).unwrap();
            rejected(&link);
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "an existing symlink is kept");
            let alias = folder.child("alias");
            std::os::unix::fs::symlink(&folder.0, &alias).unwrap();
            rejected(&alias.join("control.sock"));
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&folder.0, std::fs::Permissions::from_mode(0o755)).unwrap();
            rejected(&folder.child("control.sock"));
            std::fs::set_permissions(&folder.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        #[cfg(windows)]
        {
            let open = folder.child("open");
            std::fs::create_dir(&open).unwrap(); // its DACL inherited from the folder above: not private
            rejected(&open.join("control.sock"));
        }
    }

    #[test]
    fn named_endpoint() {
        let folder = Folder::new();
        let path = folder.child("control.sock");
        let (mut server, mut s) = (LocalServer::new(), session());
        server.listen(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777, 0o600, "the endpoint is the user's only");
        }
        assert!(LocalServer::new().listen(&path).is_err() && present(&path), "a live endpoint is never replaced");
        assert!(server.listen(&folder.child("second.sock")).is_err(), "one endpoint a server");
        client_while_polling(&mut server, &mut s, || {
            let mut client = LocalClient::new();
            client.connect(&path).unwrap();
            assert!(client.call("session.hello", "{}", SECOND).unwrap().contains("protocolVersion"), "a path connects and is accepted");
            assert_eq!(client.waits().count, 1);
        });
        // A client that sends its requests and closes before it is accepted is still taken, and the replies written to
        // its closed end cost the server nothing (no SIGPIPE, which would end this test).
        {
            let socket = local::connect(&path).unwrap();
            send(&socket, format!("{HELLO}\n{HELLO}\n").as_bytes());
        }
        for _ in 0..20 {
            server.poll(&mut s, 0);
        }
        assert_eq!(server.clients(), 0, "a client gone before it was accepted is served and collected");
        drop(server);
        assert!(!present(&path), "the server removes its own endpoint");
        let temporary = folder.child("temporary.sock");
        {
            let mut other = LocalServer::new();
            other.listen(&temporary).unwrap();
            std::fs::remove_file(&temporary).unwrap();
            std::fs::write(&temporary, "replacement").unwrap();
        }
        assert!(std::fs::metadata(&temporary).unwrap().is_file(), "cleanup keeps a replacement file");
    }

    #[test]
    fn listener_client_limit() {
        let folder = Folder::new();
        let path = folder.child("control.sock");
        let (mut server, mut s) = (LocalServer::new(), session());
        server.listen(&path).unwrap();
        let clients: Vec<UnixStream> = (0..MAX_CLIENTS + 1).map(|_| local::connect(&path).unwrap()).collect();
        for _ in 0..4 {
            server.poll(&mut s, 0);
        }
        assert_eq!(server.clients(), MAX_CLIENTS, "past MAX_CLIENTS a connection is closed at once");
        let mut last = clients.last().unwrap();
        let mut buffer = [0u8; 1];
        assert_eq!(last.read(&mut buffer).unwrap_or(0), 0, "the one past the limit sees its end");
    }

    #[test]
    fn watch_wakes_once_a_poll() {
        let folder = Folder::new();
        let path = folder.child("control.sock");
        let (mut server, mut s) = (LocalServer::new(), session());
        server.listen(&path).unwrap();
        let woken = Arc::new((Mutex::new(0usize), Condvar::new()));
        let w = woken.clone();
        server
            .watch(move || {
                *w.0.lock().unwrap() += 1;
                w.1.notify_all();
            })
            .unwrap();
        assert!(server.watch(|| {}).is_err(), "one watcher a server");
        let wakes = || *woken.0.lock().unwrap();
        let wait_for_wake = |above: usize| {
            let (count, _) = woken.1.wait_timeout_while(woken.0.lock().unwrap(), Duration::from_secs(5), |n| *n <= above).unwrap();
            *count
        };
        let mut client = LocalClient::new();
        client.connect(&path).unwrap();
        assert_eq!(wait_for_wake(0), 1, "a connection wakes the control thread");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(wakes(), 1, "once, until poll() runs again");
        server.poll(&mut s, 0); // accepts it, and watches it
        let id = client.send("session.hello", "{}", SECOND).unwrap();
        assert_eq!(wait_for_wake(1), 2, "a request wakes it");
        server.poll(&mut s, 0);
        assert!(client.wait(id, SECOND).unwrap().contains("protocolVersion"));
        std::thread::sleep(Duration::from_millis(50));
        server.poll(&mut s, 0);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(wakes(), 2, "an idle connection wakes nothing");
        // More lines than one poll answers: poll wakes the control thread itself for the rest (small answers, none held back).
        let burst: String = (0..MAX_REQUESTS_PER_TICK + 1).map(|_| r#"{"jsonrpc":"2.0","id":1,"method":"no.such"}"#.to_owned() + "\n").collect();
        let raw = local::connect(&path).unwrap();
        server.poll(&mut s, 0);
        std::thread::sleep(Duration::from_millis(50)); // whatever the connection woke, settled
        server.poll(&mut s, 0);
        let before = wakes();
        send(&raw, burst.as_bytes());
        let woken_by_request = wait_for_wake(before);
        server.poll(&mut s, 0);
        assert!(wakes() > woken_by_request, "lines left over wake at once");
        drop(client);
        drop(server); // stops the watcher
    }

    fn connected_client(server: &mut LocalServer) -> LocalClient {
        let (server_end, client_end) = local::socket_pair().unwrap();
        assert!(server.adopt(server_end));
        let mut client = LocalClient::new();
        client.adopt(client_end).unwrap();
        client
    }

    fn call_now(server: &mut LocalServer, session: &mut Session, client: &mut LocalClient, method: &str, params: &str, now: u64) -> String {
        client_while_polling_at(server, session, now, || client.call(method, params, SECOND).unwrap())
    }

    fn call_now_monotonic(server: &mut LocalServer, session: &mut Session, client: &mut LocalClient, method: &str, params: &str, now: u64) -> String {
        client_while_polling_monotonic(server, session, now, || client.call(method, params, SECOND).unwrap())
    }

    /// Keep a fake timestamp monotonic across polls, including real time spent between them.
    fn poll_at(server: &mut LocalServer, session: &mut Session, now: u64) {
        let (host_now, elapsed) = {
            let state = lock_state(&server.shared.state);
            let elapsed = u64::try_from(state.host_at.elapsed().as_nanos()).unwrap_or(u64::MAX);
            (state.host_now, elapsed)
        };
        let at = now.max(host_now.saturating_add(elapsed));
        server.poll(session, at);
    }

    fn client_while_polling_at<R: Send>(server: &mut LocalServer, session: &mut Session, now: u64, action: impl FnOnce() -> R + Send) -> R {
        std::thread::scope(|scope| {
            let client = scope.spawn(action);
            while !client.is_finished() {
                server.poll(session, now);
                std::thread::yield_now();
            }
            client.join().unwrap()
        })
    }

    fn client_while_polling_monotonic<R: Send>(server: &mut LocalServer, session: &mut Session, now: u64, action: impl FnOnce() -> R + Send) -> R {
        std::thread::scope(|scope| {
            let client = scope.spawn(action);
            while !client.is_finished() {
                poll_at(server, session, now);
                std::thread::yield_now();
            }
            client.join().unwrap()
        })
    }

    #[test]
    fn engine_lifetime_and_timing() {
        let (mut server, mut s) = (LocalServer::new(), session());
        assert!(!server.released(), "nothing attached: not released");
        let (mut desktop, mut kick, mut job) = (connected_client(&mut server), connected_client(&mut server), connected_client(&mut server));
        client_while_polling(&mut server, &mut s, || {
            assert!(desktop.call("engine.attach", "{}", SECOND).unwrap().contains(r#""accepted":true"#));
            assert!(kick.call("engine.attach", "{}", SECOND).unwrap().contains(r#""accepted":true"#));
            assert!(job.call("transport.get", "{}", SECOND).unwrap().contains(r#""result""#));
        });
        assert!(!server.released(), "attached windows keep it");
        let _ = call_now(&mut server, &mut s, &mut desktop, "engine.release", "{}", 0);
        assert!(!server.released(), "another window still keeps it");
        drop(job);
        server.poll(&mut s, 0);
        assert!(!server.released(), "a background job is not a window");
        drop(kick);
        server.poll(&mut s, 0);
        assert!(!server.released(), "a crash keeps the engine for the UI to come back to");
        let mut back = connected_client(&mut server);
        client_while_polling(&mut server, &mut s, || {
            back.call("engine.attach", "{}", SECOND).unwrap();
            back.call("engine.release", "{}", SECOND).unwrap();
        });
        assert!(server.released(), "the last window quit normally: released");

        // One window crashes, another still open quits normally -> released.
        let mut g = LocalServer::new();
        let (mut first, mut second) = (connected_client(&mut g), connected_client(&mut g));
        client_while_polling(&mut g, &mut s, || {
            first.call("engine.attach", "{}", SECOND).unwrap();
            second.call("engine.attach", "{}", SECOND).unwrap();
        });
        drop(first);
        g.poll(&mut s, 0);
        assert!(!g.released(), "one window crashed, the other still open");
        let _ = call_now(&mut g, &mut s, &mut second, "engine.release", "{}", 0);
        assert!(g.released(), "and the last one open quits normally: released");

        // engine.timing schema and parameter checks.
        let timing = call_now(&mut server, &mut s, &mut back, "engine.timing", "{}", 0);
        assert!(timing.contains(r#""warmupBlocks":512"#), "{timing}");
        assert!(timing.contains(r#""bucketBounds":[16,32,64,128,256,512,1024,2048,4096,8192,16384,32768,65536]"#), "{timing}");
        assert!(timing.contains(r#""workers":[]"#) && timing.contains(r#""instances":[]"#) && timing.contains(r#""callbackMax""#), "{timing}");
        let reset = call_now(&mut server, &mut s, &mut back, "engine.timing", r#"{"reset":true}"#, 0);
        assert!(reset.contains(r#""warmupBlocks":512"#), "{reset}");
        let bad = call_now(&mut server, &mut s, &mut back, "engine.timing", r#"{"bogus":1}"#, 0);
        assert!(bad.contains(r#""code":-32602"#), "{bad}");
    }

    #[cfg(unix)]
    #[test]
    fn apps_relay_and_disconnect_cleanup() {
        let (mut server, mut s) = (LocalServer::new(), session());
        // Direct JsonRpc without a relay returns -32601 for apps.front and apps.connect.
        let mut bare = JsonRpc::new();
        assert!(bare.dispatch(&mut s, br#"{"jsonrpc":"2.0","id":1,"method":"apps.front","params":{"app":"a"}}"#).unwrap().contains("-32601"));
        assert!(bare.dispatch(&mut s, br#"{"jsonrpc":"2.0","id":2,"method":"apps.connect","params":{"app":"a"}}"#).unwrap().contains("-32601"));

        let mut host = connected_client(&mut server);
        let t0 = 10_000_000_000u64;
        // Budget for disconnect cleanup check later.
        let _ = call_now(&mut server, &mut s, &mut host, "budget.set", r#"{"cpu":0.8,"device":8589934592}"#, t0);

        let connected = call_now(&mut server, &mut s, &mut host, "apps.connect", r#"{"app":"com.example.setlist","permissions":["play"]}"#, t0);
        assert!(connected.contains(r#""app":"com.example.setlist""#) && connected.contains(r#""connection":"#), "{connected}");
        let fd = host.take_descriptor().expect("apps.connect hands over a socket descriptor");
        let mut app = LocalClient::new();
        app.adopt(fd).unwrap();

        // App -> host request and answer.
        let asked = call_now(&mut server, &mut s, &mut app, "apps.request", r#"{"action":"oscairn.pick.performance"}"#, t0);
        assert!(asked.contains(r#""request":"#), "{asked}");
        let req_id: u64 = asked.split(r#""request":"#).nth(1).unwrap().split('}').next().unwrap().parse().unwrap();
        server.poll(&mut s, t0);
        host.poll().unwrap();
        let host_notices = host.take_notifications();
        assert!(
            host_notices.iter().any(|n| n.contains("apps.requested") && n.contains("com.example.setlist") && n.contains("oscairn.pick.performance")),
            "host hears app's request: {host_notices:?}"
        );
        let answered = call_now(&mut server, &mut s, &mut host, "apps.answer", &format!(r#"{{"request":{req_id},"result":"lib-7"}}"#), t0);
        assert!(answered.contains(r#""answered":true"#), "{answered}");
        server.poll(&mut s, t0);
        app.poll().unwrap();
        let app_notices = app.take_notifications();
        assert!(app_notices.iter().any(|n| n.contains("apps.answered") && n.contains("lib-7")), "app hears answer: {app_notices:?}");
        let dup = call_now(&mut server, &mut s, &mut app, "apps.answer", &format!(r#"{{"request":{req_id},"result":"again"}}"#), t0);
        assert!(dup.contains("No such request"), "{dup}");

        // Validation & isolation rules.
        assert!(call_now(&mut server, &mut s, &mut host, "apps.request", r#"{"app":"com.example.other","action":"x"}"#, t0).contains("not connected"));
        assert!(call_now(&mut server, &mut s, &mut app, "apps.request", r#"{"app":"com.example.other","action":"x"}"#, t0).contains("host"));
        let long = "a".repeat(65);
        for bad in ["bad name", ".hidden", "trailing.", ".", "..", "../up", long.as_str()] {
            for (method, params) in [
                ("apps.connect", format!(r#"{{"app":"{bad}"}}"#)),
                ("apps.request", format!(r#"{{"app":"{bad}","action":"x"}}"#)),
                ("apps.front", format!(r#"{{"app":"{bad}"}}"#)),
            ] {
                let r = call_now(&mut server, &mut s, &mut host, method, &params, t0);
                assert!(r.contains("-32602") && (r.contains("named with") || r.contains("An app's ID is")), "{method}, bad app id {bad}: {r}");
            }
        }
        assert!(call_now(&mut server, &mut s, &mut app, "apps.connect", r#"{"app":"com.example.other"}"#, t0).contains("itself"));
        assert!(call_now(&mut server, &mut s, &mut app, "apps.connect", r#"{"permissions":["system"]}"#, t0).contains("keep its own"));
        assert!(call_now(&mut server, &mut s, &mut app, "apps.front", r#"{"app":"com.example.setlist"}"#, t0).contains("system"));
        assert!(call_now(&mut server, &mut s, &mut host, "apps.front", r#"{"app":"com.example.setlist"}"#, t0).contains(r#""front":true"#));

        // Heartbeat: apps.ping + apps.status + apps.pong.
        let t1 = t0 + 2_000_000_000;
        poll_at(&mut server, &mut s, t1);
        app.poll().unwrap();
        let ping_notices = app.take_notifications();
        // The newest ping: an older one may still be queued from before t1, and answering it leaves the newer unanswered (silent grows).
        let ping_line = ping_notices.iter().rev().find(|n| n.contains("apps.ping")).expect("app receives apps.ping");
        let ping_num: u64 = ping_line.split(r#""ping":"#).nth(1).unwrap().split('}').next().unwrap().parse().unwrap();
        let pong = call_now_monotonic(&mut server, &mut s, &mut app, "apps.pong", &format!(r#"{{"ping":{ping_num}}}"#), t1);
        assert!(pong.contains(r#""accepted":true"#), "{pong}");
        let t2 = t1 + 2_000_000_000;
        poll_at(&mut server, &mut s, t2);
        host.poll().unwrap();
        let status_notices = host.take_notifications();
        assert!(
            status_notices.iter().rev().find(|n| n.contains("apps.status") && n.contains("com.example.setlist")).is_some_and(|n| n.contains(r#""silent":0"#)),
            "host receives apps.status with silent:0 after pong: {status_notices:?}"
        );

        // Per-app connection limit (4 total: 1 existing + 3 new). Each speaks once so the server drops its `kept` FD copy.
        let mut extras = Vec::new();
        for _ in 0..(MAX_CONNECTIONS_PER_APP - 1) {
            let r = call_now(&mut server, &mut s, &mut app, "apps.connect", "{}", t2);
            assert!(r.contains(r#""connection":"#), "{r}");
            let mut c = LocalClient::new();
            c.adopt(app.take_descriptor().unwrap()).unwrap();
            assert!(call_now(&mut server, &mut s, &mut c, "session.hello", "{}", t2).contains("protocolVersion"));
            extras.push(c);
        }
        let over = call_now(&mut server, &mut s, &mut app, "apps.connect", "{}", t2);
        assert!(over.contains("Too many connections for this app"), "{over}");
        drop(extras);
        server.poll(&mut s, t2);
        assert_eq!(server.clients(), 2, "only host and main app remain");

        // Pending request cancellation + memory reservation freed after grace on disconnect.
        let launched = call_now(&mut server, &mut s, &mut host, "memory.launch", r#"{"app":"com.example.setlist","reserve":67108864}"#, t2);
        assert!(launched.contains(r#""admitted":true"#), "{launched}");
        let pending = call_now(&mut server, &mut s, &mut host, "apps.request", r#"{"app":"com.example.setlist","action":"save"}"#, t2);
        let pending_id: u64 = pending.split(r#""request":"#).nth(1).unwrap().split('}').next().unwrap().parse().unwrap();
        drop(app);
        let disconnect_deadline = Instant::now() + SECOND;
        while server.clients() != 1 && Instant::now() < disconnect_deadline {
            server.poll(&mut s, t2 + 100_000_000);
            std::thread::yield_now();
        }
        assert_eq!(server.clients(), 1, "dropped app is collected");
        server.poll(&mut s, t2 + 200_000_000);
        host.poll().unwrap();
        let cancel_notices = host.take_notifications();
        assert!(
            cancel_notices.iter().any(|n| n.contains("apps.answered") && n.contains(&format!(r#""request":{pending_id},"result":"""#))),
            "pending request canceled on disconnect: {cancel_notices:?}"
        );
        // Before 3s grace: still running.
        let mid = call_now(&mut server, &mut s, &mut host, "memory.state", "{}", t2 + 1_000_000_000);
        assert!(mid.contains("com.example.setlist"), "kept during grace: {mid}");
        // After 3s grace: freed.
        server.poll(&mut s, t2 + 5_000_000_000);
        let after = call_now(&mut server, &mut s, &mut host, "memory.state", "{}", t2 + 5_000_000_000);
        assert!(!after.contains("com.example.setlist"), "freed after grace: {after}");
    }

    #[test]
    fn apps_lifecycle_rpc() {
        let folder = Folder::new();
        crate::files::TEST_DATA_HOME.set(Some(folder.0.clone()));
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::files::TEST_DATA_HOME.set(None);
            }
        }
        let _restore = Restore;

        let apps_dir = folder.0.join("Apps");
        let app_data = folder.0.join("AppData").join("com.example.demo");
        let v1 = apps_dir.join("com.example.demo@1.0.0");
        let v2 = apps_dir.join("com.example.demo@2.0.0");
        std::fs::create_dir_all(&v1).unwrap();
        std::fs::create_dir_all(&v2).unwrap();
        std::fs::create_dir_all(&app_data).unwrap();
        std::fs::write(app_data.join("state.json"), "{}").unwrap();
        let rec = r#"{"listing":"com.example.demo","name":"Demo","installed":100,"key":"k","status":"trusted","permissions":["play"]}"#;
        std::fs::write(v1.join("installed.json"), rec).unwrap();
        std::fs::write(v2.join("installed.json"), rec).unwrap();

        let (mut server, mut s) = (LocalServer::new(), session());
        let mut client = connected_client(&mut server);

        // apps.failed rolls back 2.0.0 -> 1.0.0.
        let rolled = call_now(&mut server, &mut s, &mut client, "apps.failed", r#"{"app":"com.example.demo","version":"2.0.0"}"#, 0);
        assert_eq!(rolled, r#"{"jsonrpc":"2.0","id":1,"result":{"version":"1.0.0"}}"#);
        assert!(!v2.exists() && v1.exists());

        // apps.started with a new 3.0.0 removes 1.0.0.
        let v3 = apps_dir.join("com.example.demo@3.0.0");
        std::fs::create_dir_all(&v3).unwrap();
        std::fs::write(v3.join("installed.json"), rec).unwrap();
        let started = call_now(&mut server, &mut s, &mut client, "apps.started", r#"{"app":"com.example.demo","version":"3.0.0"}"#, 0);
        assert_eq!(started, r#"{"jsonrpc":"2.0","id":2,"result":{"version":"3.0.0"}}"#);
        assert!(!v1.exists() && v3.exists());

        // apps.removeData refuses while installed.
        let blocked = call_now(&mut server, &mut s, &mut client, "apps.removeData", r#"{"app":"com.example.demo"}"#, 0);
        assert!(blocked.contains("-32005") && blocked.contains("installed"), "{blocked}");

        // Uninstall manually and remove data.
        std::fs::remove_dir_all(&v3).unwrap();
        let removed = call_now(&mut server, &mut s, &mut client, "apps.removeData", r#"{"app":"com.example.demo"}"#, 0);
        assert_eq!(removed, r#"{"jsonrpc":"2.0","id":4,"result":{"removed":true}}"#);
        assert!(!app_data.exists());
    }

    #[test]
    fn load_window_serves_safe_and_refuses_mutating() {
        let (mut server, mut s) = (LocalServer::new(), session());
        let (mut loader, mut watcher) = (connected_client(&mut server), connected_client(&mut server));

        // 1. Inside load_window: session.hello and session.status succeed; transport.set gets -32009 and engine.busy follows.
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (e1, r1) = (entered.clone(), release.clone());
        DISPATCH_HOOK.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(move |sess, line| {
                if std::str::from_utf8(line).is_ok_and(|t| t.contains("transport.get")) {
                    load_window(sess, || {
                        e1.store(true, Ordering::Release);
                        while !r1.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                    });
                }
            }));
        });
        struct ClearHook;
        impl Drop for ClearHook {
            fn drop(&mut self) {
                DISPATCH_HOOK.with(|cell| *cell.borrow_mut() = None);
            }
        }
        let _clear = ClearHook;

        let load_id = loader.send("transport.get", "{}", SECOND).unwrap();
        std::thread::scope(|scope| {
            let e2 = entered.clone();
            let r2 = release.clone();
            let w_handle = scope.spawn(move || {
                while !e2.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                // Wait past TAKEOVER (25 ms) so the scoped helper thread is serving.
                std::thread::sleep(Duration::from_millis(45));
                let hello = watcher.call("session.hello", "{}", SECOND).unwrap();
                let status = watcher.call("session.status", "{}", SECOND).unwrap();
                let mutate = watcher.call("transport.set", r#"{"tempo":130}"#, SECOND).unwrap();
                r2.store(true, Ordering::Release);
                (watcher, hello, status, mutate)
            });
            server.poll(&mut s, 0);
            let (mut watcher, hello, status, mutate) = w_handle.join().unwrap();
            assert!(hello.contains("protocolVersion"), "hello runs during load: {hello}");
            assert!(status.contains("sampleRate"), "safe read runs inside load_window: {status}");
            assert!(mutate.contains("-32009") && mutate.contains(r#""busy":"transport.get""#), "mutation refused during load: {mutate}");
            watcher.poll().unwrap();
            let notices = watcher.take_notifications();
            assert!(notices.iter().any(|n| n.contains("engine.busy") && n.contains(r#""busy":false"#)), "engine.busy clears after load: {notices:?}");
        });
        assert!(loader.wait(load_id, SECOND).unwrap().contains(r#""tempo""#));

        // 2. Outside load_window: session.hello still succeeds, while session.status is refused with -32009.
        let (mut server, mut s) = (LocalServer::new(), session());
        let (mut loader, mut watcher) = (connected_client(&mut server), connected_client(&mut server));
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (e1, r1) = (entered.clone(), release.clone());
        DISPATCH_HOOK.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(move |sess, line| {
                if std::str::from_utf8(line).is_ok_and(|t| t.contains("transport.get")) {
                    e1.store(true, Ordering::Release);
                    while !r1.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    sess.commit().unwrap(); // as a load that lands: a graph change
                }
            }));
        });
        let load_id = loader.send("transport.get", "{}", SECOND).unwrap();
        std::thread::scope(|scope| {
            let e2 = entered.clone();
            let r2 = release.clone();
            let w_handle = scope.spawn(move || {
                while !e2.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                std::thread::sleep(Duration::from_millis(45));
                let hello = watcher.call("session.hello", "{}", SECOND).unwrap();
                let status = watcher.call("session.status", "{}", SECOND).unwrap();
                let subscribed = watcher.call("subscribe", r#"{"topics":["status","graph.changed"]}"#, SECOND).unwrap();
                let left = watcher.call("unsubscribe", r#"{"topics":["record"]}"#, SECOND).unwrap();
                let unknown = watcher.call("subscribe", r#"{"topics":["nothing"]}"#, SECOND).unwrap();
                r2.store(true, Ordering::Release);
                (watcher, hello, status, subscribed, left, unknown)
            });
            server.poll(&mut s, 0);
            let (mut watcher, hello, status, subscribed, left, unknown) = w_handle.join().unwrap();
            // Connection-local, so never refused as busy (#920); what the request changed after it is heard, and the status.
            assert!(subscribed.contains(r#""accepted":true"#) && left.contains(r#""accepted":true"#), "{subscribed} {left}");
            assert!(unknown.contains("Unknown subscription topic"), "{unknown}");
            server.poll(&mut s, 0);
            watcher.poll().unwrap();
            let heard = watcher.take_notifications();
            assert!(heard.iter().any(|n| n.contains(r#""method":"status""#)), "status follows: {heard:?}");
            assert!(heard.iter().any(|n| n.contains(r#""method":"graph.changed""#)), "the running request's own change is heard: {heard:?}");
            assert!(hello.contains("protocolVersion"), "hello runs outside load_window: {hello}");
            assert!(status.contains("-32009"), "session.status refused outside load_window: {status}");
        });
        assert!(loader.wait(load_id, SECOND).unwrap().contains(r#""tempo""#));
    }


    #[test]
    fn app_budget_matches_cpp() {
        let make = |app: &str| {
            let (server, client) = local::socket_pair().unwrap();
            let mut peer = Peer::new(1, Stream::new(server).unwrap());
            peer.app = app.to_owned();
            let state = ServerState {
                host_at: Instant::now() + Duration::from_secs(3600), // a frozen injected clock: no refill during the test
                peers: vec![peer],
                ..ServerState::default()
            };
            (state, client)
        };
        let refusal = |decision: Result<BudgetDecision, String>| match decision.unwrap() {
            BudgetDecision::Refuse { reply, .. } => reply.unwrap(),
            _ => panic!("request was not refused"),
        };
        let cheap = br#"{"jsonrpc":"2.0","id":1,"method":"session.status"}"#;
        let (mut state, _client) = make("flood");
        for _ in 0..500 {
            assert!(matches!(state.over_budget(1, cheap, false), Ok(BudgetDecision::Run { .. })));
        }
        let reply = refusal(state.over_budget(1, cheap, false));
        assert!(reply.contains(r#""code":-32010"#) && reply.contains("This app is sending too much; this did not run.") && reply.contains(r#""retryMs""#), "{reply}");

        let batch = |method: &str, count: usize| {
            let one = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}"}}"#);
            format!("[{}]", vec![one; count].join(","))
        };
        let (mut state, _client) = make("batch");
        let sixty_four = batch("session.status", 64);
        for _ in 0..7 {
            assert!(matches!(state.over_budget(1, sixty_four.as_bytes(), false), Ok(BudgetDecision::Run { .. })));
        }
        let reply = refusal(state.over_budget(1, sixty_four.as_bytes(), false));
        assert_eq!(reply.matches(r#""code":-32010"#).count(), 64, "{reply}");
        assert!(reply.contains(r#""retryMs""#), "{reply}");

        let (mut state, _client) = make("expensive");
        let seventeen = batch("library.save", 17);
        let reply = refusal(state.over_budget(1, seventeen.as_bytes(), false));
        assert_eq!(reply.matches(r#""code":-32010"#).count(), 17, "{reply}");
        assert!(!reply.contains("retryMs"), "an over-burst batch cannot run later: {reply}");
    }

    #[test]
    fn a_method_not_listed_as_cheap_is_expensive() {
        let (server, _client) = local::socket_pair().unwrap();
        let mut peer = Peer::new(1, Stream::new(server).unwrap());
        peer.app = "any".to_owned();
        let mut state = ServerState { peers: vec![peer], ..ServerState::default() };
        let mut expensive = |request: &str| {
            state.budgets.clear();
            matches!(state.over_budget(1, request.as_bytes(), false), Ok(BudgetDecision::Run { expensive: true, .. }))
        };
        for method in [
            "audition.start", "effects.create", "record.retro", "sounds.select", "presets.list", "audio.devices", "plugins.list", "library.query",
            "packages.installed", "a.methodAddedLater",
        ] {
            assert!(expensive(&format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}"}}"#)), "{method}");
            assert!(expensive(&format!(r#"[{{"jsonrpc":"2.0","id":1,"method":"{method}"}}]"#)), "{method} in a batch");
        }
        assert!(expensive(r#"{"jsonrpc":"2.0","id":1}"#), "no method named");
        for method in ["notes.send", "params.set", "apps.request"] {
            assert!(!expensive(&format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}"}}"#)), "{method}");
        }
    }

    /// A host (peer 1) reading nothing, and an app's main connection for each of `apps` (peers 2, 3 ...).
    fn host_and_apps(apps: &[&str]) -> (ServerState, Vec<UnixStream>) {
        let (mut state, mut clients) = (ServerState::default(), Vec::new());
        for (id, app) in (1..).zip(std::iter::once(&"").chain(apps)) {
            let (server, client) = local::socket_pair().unwrap();
            let mut peer = Peer::new(id, Stream::new(server).unwrap());
            if !app.is_empty() {
                (peer.app, peer.main, peer.host) = ((*app).to_owned(), true, 1);
            }
            state.peers.push(peer);
            clients.push(client);
        }
        (state, clients)
    }

    #[test]
    fn sixteen_requests_of_an_app_wait_at_most() {
        let (mut state, _clients) = host_and_apps(&["flood", "calm"]);
        for i in 0..MAX_REQUESTS_PER_APP {
            assert!(state.relay_request(2, "", "x.small", "").is_ok(), "request {i}");
        }
        assert!(state.relay_request(2, "", "x.small", "").unwrap_err().contains("16 requests waiting"));
        assert!(state.relay_request(3, "", "x.small", "").is_ok(), "another app's requests are its own");
        state.relay_answer(1, 1, "").unwrap();
        assert!(state.relay_request(2, "", "x.small", "").is_ok(), "one answered, the app may ask again");
    }

    #[test]
    fn what_an_app_relays_stays_in_its_share_of_the_hosts_queue() {
        // 16 KiB of line breaks, quoted as 6 bytes each: about 96 KiB a line.
        let breaks = "\n".repeat(16384);
        let full = |r: Result<String, String>| match r {
            Ok(_) => false,
            Err(e) => {
                assert!(e.contains("not reading"), "{e}");
                true
            }
        };
        // Requests, each on the host's stream already (the answers below wait as notices).
        let (mut state, _clients) = host_and_apps(&["flood", "calm"]);
        let mut taken = 0;
        while !full(state.relay_request(2, "", "x.big", &breaks)) {
            taken += 1;
            assert!(taken < MAX_REQUESTS_PER_APP, "never refused");
            state.peers[0].queue_notices().unwrap();
        }
        assert_eq!(state.requests.len(), taken, "a refused request does not wait for an answer");
        assert!(state.peers[0].relayed_for("flood") <= MAX_QUEUED_BYTES / 4, "half the queue, split between two apps");
        assert!(!full(state.relay_request(3, "", "x.big", &breaks)), "another app's request still goes");

        // Many apps' first lines, each within its share, never pass three quarters of the queue.
        let names: Vec<String> = (0..MAX_APP_CLIENTS).map(|i| format!("app{i}")).collect();
        let (mut state, _clients) = host_and_apps(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let refused = (2..).take(MAX_APP_CLIENTS).filter(|&id| full(state.relay_request(id, "", "x.big", &breaks))).count();
        assert!(refused > 0 && refused < MAX_APP_CLIENTS, "{refused} refused");
        assert!(state.peers[0].notices.iter().map(|(line, _)| line.len() + 1).sum::<usize>() <= MAX_QUEUED_BYTES / 4 * 3);

        // Answers cost the app as its requests do; one refused may be given again once the host has read.
        let (mut state, _clients) = host_and_apps(&["answers"]);
        for _ in 0..16 {
            state.relay_request(1, "answers", "x.ask", "").unwrap();
        }
        let refused: Vec<u64> = (1..=16).filter(|&n| full(state.relay_answer(2, n, &breaks))).collect();
        assert!(!refused.is_empty() && refused.len() < 16, "{refused:?} refused");
        state.peers[0].notices.clear();
        assert!(!full(state.relay_answer(2, refused[0], "done")), "a refused answer stays open");
    }

    #[test]
    fn app_flood_closes_every_its_connections() {
        let pair = |id, app: &str| {
            let (server, client) = local::socket_pair().unwrap();
            let mut peer = Peer::new(id, Stream::new(server).unwrap());
            peer.app = app.to_owned();
            (peer, client)
        };
        let (first, _first_client) = pair(1, "flood");
        let (second, _second_client) = pair(2, "flood");
        let (calm, _calm_client) = pair(3, "calm");
        let mut state = ServerState { peers: vec![first, second, calm], ..ServerState::default() };
        let one = r#"{"jsonrpc":"2.0","id":1,"method":"library.save"}"#;
        let batch = format!("[{}]", vec![one; 17].join(","));
        // Each refusal is less than APP_FLOOD_GAP_NS apart; the fourth spans APP_FLOOD_NS.
        for step in 0u64..=4 {
            state.host_at = Instant::now() - Duration::from_millis(4000 + step * 900);
            let result = state.over_budget(1, batch.as_bytes(), false);
            assert_eq!(result.is_err(), step == 4, "flood step {step}");
        }
        assert!(!state.peers[0].stream.is_open());
        assert!(!state.peers[1].stream.is_open(), "the app's other connection closes too");
        assert!(state.peers[2].stream.is_open(), "another app keeps its budget and connection");
    }
}
