// SPDX-License-Identifier: AGPL-3.0-or-later
//! JSON-RPC over the local transport (core/control/src/local_socket.cpp): `LocalServer`, which answers each connection
//! through a `JsonRpc` of its own on the control thread, and `LocalClient`.
//! Not yet here, landing with the Session state they reach: the apps relay (apps.connect handing a connection over,
//! apps.request, answer and pong, pings, apps.status, app memory let go when its connections close), the load window (a
//! helper thread answering the other clients while a request runs long, -32009 busy refusals, engine.busy), and
//! `released()` (engine.attach and engine.release).

use crate::json::{self, Value};
use crate::local_transport::{self as local, ListenError, PollFd, Stream, UnixListener, UnixStream, POLLIN, POLLOUT};
use crate::rpc::{MAX_DEPTH, MAX_MESSAGE_BYTES};
use crate::{sys, JsonRpc, Session};
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const MAX_CLIENTS: usize = 8;
pub const MAX_QUEUED_BYTES: usize = local::MAX_QUEUED_BYTES;
pub const MAX_REQUESTS_PER_TICK: usize = 16; // per client

struct Peer {
    stream: Stream,
    rpc: JsonRpc,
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

fn lock(m: &Mutex<Watched>) -> MutexGuard<'_, Watched> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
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

/// Unix-domain stream transport for JSON-RPC (Winsock's AF_UNIX on Windows). It belongs to the control thread: `poll`
/// never waits, and neither audio nor MIDI callbacks call it.
#[derive(Default)]
pub struct LocalServer {
    listener: Option<UnixListener>,
    path: Option<PathBuf>,
    endpoint: local::Identity,
    peers: Vec<Peer>,
    watch: Option<Watch>,
}

impl LocalServer {
    pub fn new() -> Self {
        Self::default()
    }

    /// The parent folder must be owned by this user and private (0700; on Windows a DACL that allows only this user and
    /// SYSTEM). Never replaces an existing endpoint. The socket is 0600 (the same DACL); no TCP listener exists.
    pub fn listen(&mut self, path: &Path) -> Result<(), ListenError> {
        if self.listener.is_some() || self.path.is_some() {
            return Err(ListenError::Failed(io::Error::other("Local server already bound")));
        }
        let (listener, identity) = local::listen(path)?;
        self.listener = Some(listener);
        self.endpoint = identity;
        self.path = Some(path.to_owned());
        Ok(())
    }

    /// A connection made elsewhere (socket activation, a test's pair); refused past the client limit.
    pub fn adopt(&mut self, socket: UnixStream) -> bool {
        if self.peers.len() >= MAX_CLIENTS {
            return false;
        }
        match Stream::new(socket) {
            Ok(stream) => {
                self.peers.push(Peer { stream, rpc: JsonRpc::new() });
                true
            }
            Err(_) => false,
        }
    }

    pub fn clients(&self) -> usize {
        self.peers.len()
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
        let fds = self.listener.iter().map(|l| PollFd::new(sys::raw(l), POLLIN)).collect();
        let shared = Arc::new((Mutex::new(Watched { fds, armed: self.listener.is_some(), stopping: false }), Condvar::new()));
        let wake: Wake = Arc::new(wake);
        let (s, w) = (shared.clone(), wake.clone());
        let thread = std::thread::Builder::new().name("oscairn-watch".into()).spawn(move || Watch::run(&s, &signaled, &w))?;
        self.watch = Some(Watch { shared, signal, wake, thread: Some(thread) });
        Ok(())
    }

    fn accept(&mut self) {
        let Some(listener) = &self.listener else { return };
        for _ in 0..MAX_CLIENTS {
            match listener.accept() {
                // Past the limit a connection is closed at once.
                Ok((socket, _)) if self.peers.iter().filter(|p| p.stream.is_open()).count() < MAX_CLIENTS => match Stream::new(socket) {
                    Ok(stream) => self.peers.push(Peer { stream, rpc: JsonRpc::new() }),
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
    }

    /// The connections' requests answered, at most MAX_REQUESTS_PER_TICK each, then what changed sent to every client: a
    /// request one client made reaches the others in this poll. A client that fails (an oversized line, a full queue, a
    /// write to a closed socket) is closed alone.
    pub fn poll(&mut self, session: &mut Session, now: u64) {
        self.accept();
        for peer in &mut self.peers {
            if serve(peer, session).is_err() {
                peer.stream.close(); // failure isolates this client
            }
        }
        let mut more = false;
        for peer in &mut self.peers {
            let stream = &mut peer.stream;
            if !stream.is_open() {
                continue;
            }
            let mut send = || -> io::Result<bool> {
                // End of a write-half: finish queued complete requests and responses first.
                if !stream.eof {
                    for notice in peer.rpc.notifications(session, now) {
                        stream.queue(notice.as_bytes())?;
                    }
                }
                stream.flush()?;
                let lines = stream.has_line();
                if stream.eof && !lines && stream.output.is_empty() {
                    stream.close();
                }
                Ok(lines)
            };
            match send() {
                Ok(lines) => more |= lines, // over this poll's share: the rest at once, not at the next timer
                Err(_) => stream.close(),
            }
        }
        self.peers.retain(|p| p.stream.is_open());
        if let Some(w) = &self.watch {
            // What the watcher looks at next: new requests, and room for replies held back.
            let mut fds: Vec<PollFd> = self.listener.iter().map(|l| PollFd::new(sys::raw(l), POLLIN)).collect();
            for peer in &self.peers {
                let s = &peer.stream;
                let events = if s.eof { 0 } else { POLLIN } | if s.output.is_empty() { 0 } else { POLLOUT };
                if let (true, Some(raw)) = (events != 0, s.raw()) {
                    fds.push(PollFd::new(raw, events));
                }
            }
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

/// One connection's share of a poll: its lines read and answered.
fn serve(peer: &mut Peer, session: &mut Session) -> io::Result<()> {
    let (mut requests, mut reads) = (0, 0);
    while requests < MAX_REQUESTS_PER_TICK {
        if let Some(line) = peer.stream.line() {
            if line.len() > MAX_MESSAGE_BYTES {
                return Err(io::Error::new(ErrorKind::InvalidData, "Request too large"));
            }
            if let Some(reply) = peer.rpc.dispatch(session, &line) {
                peer.stream.queue(reply.as_bytes())?;
            }
            requests += 1;
        } else {
            if reads >= 16 || !peer.stream.read(MAX_MESSAGE_BYTES + 1)? {
                break;
            }
            reads += 1;
        }
    }
    Ok(())
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.watch = None; // before the sockets it watches close
        self.listener = None;
        if let Some(path) = &self.path {
            local::remove_endpoint(path, &self.endpoint);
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
        if json::repeats(members) {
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
        self.stream = Some(Stream::new(socket)?);
        Ok(())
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

    const SECOND: Duration = Duration::from_secs(1);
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
}
