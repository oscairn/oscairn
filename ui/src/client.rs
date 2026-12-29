// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's control socket (docs/control-protocol.md): one compact JSON-RPC document per
//! line over a Unix stream (on Windows Winsock's AF_UNIX, as core/control/src/local_transport.h), as a trusted client of its path. Unlike the C++ LocalClient, a request
//! that takes long never closes the connection: it stays out, the UI shows the engine busy, and its
//! answer is taken whenever it comes. Only the socket closing ends a connection; it is then made
//! again each second.
//!
//! A reader thread of its own does all the waiting and a writer thread of its own all the writing: the UI thread
//! only queues a request and is never blocked on the engine, however many it sends or slowly the engine reads.
//! `R` is what the caller wants to know about each request when its answer comes.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
#[cfg(windows)]
use uds_windows::UnixStream;

const MAX_LINE: u64 = 2 << 20; // a setlist is at most 1 MiB; its reply, escaped, a little more

pub enum Event<R> {
    /// Connected and answered `session.hello`: ask for what to show, subscribe.
    Connected,
    Lost(String),
    Reply { request: R, result: Result<Value, Error> },
    /// The engine refused a request as busy (-32009) and named the long request it is busy with (`data.busy`:
    /// `library.load`, `performance.prepare`, ...): sent just before that request's own `Reply`.
    Busy { method: String },
    /// A subscription's notification (`status`, `graph.changed`, ...).
    Notification { method: String, params: Value },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub code: i64,
    pub message: String,
    /// The error's `data`: what the engine said beside its words (null for none).
    pub data: Value,
}

/// The engine is busy with a long request and refused this one (docs/control-protocol.md, "Long requests").
pub const BUSY: i64 = -32009;

/// How long a request the engine refused as busy waits before it is asked again: the pace of the JUCE job's wait, which the
/// Library's opening and the Setlist both keep.
pub const BUSY_RETRY: Duration = Duration::from_millis(100);

/// The long requests that open a Performance: while one runs, the engine is busy with a load.
pub fn is_load(method: &str) -> bool {
    ["library.load", "performance.load", "performance.new", "performance.prepare", "performance.reopen"].contains(&method)
}

/// What a screen says when the engine refused its request as busy: in the words of the player's wait, not the engine's
/// (which names a method).
fn busy_message(method: &str) -> String {
    if is_load(method) { "Still opening a Performance. Try again in a moment.".into() } else { "The engine is busy. Try again in a moment.".into() }
}

/// What a screen says of a request the engine refused: a busy answer in its own calm words, any other the engine's reason.
pub fn refusal(e: &Error) -> String {
    if e.code == BUSY { e.message.clone() } else { format!("The engine refused: {}", e.message) }
}

struct Pending<R> {
    request: R,
    sent: Instant,
}

/// How many requests wait to be written: a page's whole burst fits, a runaway does not grow without end.
const QUEUE: usize = 4096;

pub struct Client<R> {
    writer: Mutex<Option<SyncSender<String>>>,
    pending: Mutex<HashMap<u64, Pending<R>>>,
    next: AtomicU64,
    stopping: AtomicBool,
    /// The connection, for `stop` to end, and the reader thread.
    stream: Mutex<Option<UnixStream>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

// A poisoned lock only means another thread panicked holding it; the map and stream are still whole.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<R: Send + 'static> Client<R> {
    /// Starts the reader thread; `on_event` is called on it.
    pub fn start(path: PathBuf, on_event: impl Fn(Event<R>) + Send + 'static) -> std::io::Result<Arc<Client<R>>> {
        let client = Arc::new(Client { writer: Mutex::new(None), pending: Mutex::new(HashMap::new()), next: AtomicU64::new(1), stopping: AtomicBool::new(false), stream: Mutex::new(None), thread: Mutex::new(None) });
        let me = client.clone();
        let thread = std::thread::Builder::new().name("engine-reader".into()).spawn(move || me.run(path, on_event))?;
        *lock(&client.thread) = Some(thread);
        Ok(client)
    }

    /// Ends the connection and both threads before it returns, for a UI that ends before its program (embed.rs). Not called
    /// on the reader thread.
    #[cfg(any(feature = "embed", test))]
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Some(stream) = lock(&self.stream).take() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(thread) = lock(&self.thread).take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }

    fn run(&self, path: PathBuf, on_event: impl Fn(Event<R>)) {
        // Fast initial reconnect backoff (100ms -> 250ms -> 500ms -> 1s) so startup socket races recover before the
        // calm grace window ends (#1007).
        const BACKOFF_MS: [u64; 4] = [100, 250, 500, 1000];
        let mut misses: usize = 0;
        while !self.stopping.load(Ordering::SeqCst) {
            match crate::apps::connect(&path).and_then(|s| Ok((s.try_clone()?, s.try_clone()?, s))) {
                Ok((read, mut write, stream)) => {
                    misses = 0;
                    *lock(&self.stream) = Some(stream);
                    // Stopped as it connected: `stop` may have looked for the connection before it was there.
                    if self.stopping.load(Ordering::SeqCst) {
                        return;
                    }
                    let (queue, docs) = sync_channel::<String>(QUEUE);
                    // A write that blocks (the engine not reading) just waits: a request cut part way would break the frame, and the
                    // connection is only ever ended by the socket closing, or here by a write that failed.
                    let writer = std::thread::Builder::new().name("engine-writer".into()).spawn(move || {
                        for doc in docs {
                            if write.write_all(doc.as_bytes()).is_err() {
                                let _ = write.shutdown(std::net::Shutdown::Both);
                                break;
                            }
                        }
                    });
                    *lock(&self.writer) = Some(queue);
                    let hello = self.write(0, "session.hello", json!({}));
                    let why = if hello { self.read(read, &on_event) } else { "session.hello not sent".into() };
                    *lock(&self.writer) = None;
                    if let Some(stream) = lock(&self.stream).take() {
                        let _ = stream.shutdown(std::net::Shutdown::Both); // a write that waits ends too
                    }
                    if let Ok(writer) = writer {
                        let _ = writer.join();
                    }
                    // What was out gets no answer now: each is heard as failed.
                    let lost: Vec<Pending<R>> = lock(&self.pending).drain().map(|(_, p)| p).collect();
                    for p in lost {
                        on_event(Event::Reply { request: p.request, result: Err(Error { code: 0, message: "the engine's connection closed".into(), data: Default::default() }) });
                    }
                    on_event(Event::Lost(why));
                }
                Err(e) => on_event(Event::Lost(format!("cannot connect to {}: {e}", path.display()))),
            }
            if !self.stopping.load(Ordering::SeqCst) {
                let wait = Duration::from_millis(BACKOFF_MS[misses.min(BACKOFF_MS.len() - 1)]);
                misses = misses.saturating_add(1);
                std::thread::park_timeout(wait);
            }
        }
    }

    fn read(&self, stream: UnixStream, on_event: &impl Fn(Event<R>)) -> String {
        let mut lines = BufReader::new(stream);
        let mut line = Vec::new();
        loop {
            line.clear();
            // Bounded, so a runaway peer cannot grow it without end: a longer line is not the engine's.
            match (&mut lines).take(MAX_LINE + 1).read_until(b'\n', &mut line) {
                Ok(0) => return "the engine closed the connection".into(),
                Err(e) => return format!("read: {e}"),
                Ok(n) if n as u64 > MAX_LINE => return "a reply longer than 2 MiB".into(),
                Ok(_) => {}
            }
            // Not JSON (garbage, or a line cut off by a close): passed over.
            let Ok(mut doc) = serde_json::from_slice::<Value>(&line) else { continue };
            if let Some(method) = doc.get("method").and_then(Value::as_str) {
                let method = method.to_string();
                on_event(Event::Notification { method, params: doc["params"].take() });
                continue;
            }
            let Some(id) = doc.get("id").and_then(Value::as_u64) else { continue };
            if id == 0 {
                on_event(Event::Connected); // session.hello's answer
                continue;
            }
            let Some(p) = lock(&self.pending).remove(&id) else { continue };
            let result = match doc.get("error") {
                Some(e) if e["code"].as_i64() == Some(BUSY) => {
                    let method = e["data"]["busy"].as_str().unwrap_or_default().to_string();
                    let message = busy_message(&method);
                    if !method.is_empty() {
                        on_event(Event::Busy { method });
                    }
                    Err(Error { code: BUSY, message, data: Default::default() })
                }
                Some(e) => Err(Error { code: e["code"].as_i64().unwrap_or(0), message: e["message"].as_str().unwrap_or("error").into(), data: e["data"].clone() }),
                None => Ok(doc["result"].take()),
            };
            on_event(Event::Reply { request: p.request, result });
        }
    }

    /// Sends a request without waiting; false when there is no connection or the engine has
    /// stopped reading (`QUEUE` requests waiting), and then `request` is dropped.
    pub fn send(&self, request: R, method: &str, params: Value) -> bool {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.pending).insert(id, Pending { request, sent: Instant::now() });
        let sent = self.write(id, method, params);
        if !sent {
            lock(&self.pending).remove(&id);
        }
        sent
    }

    fn write(&self, id: u64, method: &str, params: Value) -> bool {
        let doc = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string() + "\n";
        let Some(w) = lock(&self.writer).clone() else { return false };
        match w.try_send(doc) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => false, // the engine has stopped reading: this request is dropped, the connection is not
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// How long the oldest request still out for which `counts` holds has been out.
    pub fn waiting(&self, counts: impl Fn(&R) -> bool) -> Option<Duration> {
        lock(&self.pending).values().filter(|p| counts(&p.request)).map(|p| p.sent.elapsed()).max()
    }

    #[cfg(test)]
    pub fn connected(&self) -> bool {
        lock(&self.writer).is_some()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::net::UnixListener;
    #[cfg(windows)]
    use uds_windows::UnixListener;
    use std::sync::mpsc::{self, Receiver};

    pub const WAIT: Duration = Duration::from_secs(3);

    /// The client's events as text, in order.
    fn events() -> (impl Fn(Event<&'static str>) + Send + 'static, Receiver<String>) {
        let (tx, rx) = mpsc::channel();
        let on = move |e| {
            let _ = tx.send(match e {
                Event::Connected => "connected".to_string(),
                Event::Lost(_) => "lost".into(),
                Event::Reply { request, result } => format!("{request}:{}", result.map(|_| "ok".to_string()).unwrap_or_else(|e| e.code.to_string())),
                Event::Notification { method, .. } => method,
                Event::Busy { method } => format!("busy:{method}"),
            });
        };
        (on, rx)
    }

    /// The engine's end of a connection: reads requests, writes whatever a test wants.
    pub struct FakeEngine {
        /// The `panel.lamps` params the shell asked, kept apart: a screen lights its lamps whenever it shows, and a test asking
        /// for the next request is not after them (they are not answered).
        pub lamps: Vec<Value>,
        /// The apps the shell said were in front (apps.front), set aside as the lamps are: a test asks for the requests it expects.
        pub fronts: Vec<String>,
        reader: BufReader<UnixStream>,
        pub writer: UnixStream,
    }

    /// Its end is over at once, as an engine's that ended: a close alone waits for every copy of the socket, and on Windows a
    /// process another test starts at that moment can hold one.
    impl Drop for FakeEngine {
        fn drop(&mut self) {
            let _ = self.writer.shutdown(std::net::Shutdown::Both);
        }
    }

    impl FakeEngine {
        pub fn new(stream: UnixStream) -> FakeEngine {
            FakeEngine { lamps: vec![], fronts: vec![], reader: BufReader::new(stream.try_clone().unwrap()), writer: stream }
        }
        /// The next request, which a test knows is coming; one that does not in a minute (or a connection that ends) fails the
        /// test, not the whole run: a blocked read here once held every test thread on Windows.
        pub fn request(&mut self) -> Value {
            self.try_request(Duration::from_secs(60)).expect("no request came in a minute, or the connection ended")
        }
        /// The next request if one comes within `wait`, else None (for a test that answers what it is asked until the shell is quiet).
        pub fn try_request(&mut self, wait: Duration) -> Option<Value> {
            loop {
                // Polled non-blocking (the socket's mode, shared by the reader's end): Windows' AF_UNIX ignores SO_RCVTIMEO, so a
                // read timeout there never came and a test waiting for "no request" blocked for good.
                let until = std::time::Instant::now() + wait;
                let mut l = String::new();
                self.writer.set_nonblocking(true).unwrap();
                let read = loop {
                    match self.reader.read_line(&mut l) {
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(1)),
                        read => break read,
                    }
                };
                self.writer.set_nonblocking(false).unwrap();
                let r: Value = read.ok().filter(|n| *n > 0).and_then(|_| serde_json::from_str(&l).ok())?;
                if r["method"] == "apps.front" {
                    self.fronts.push(r["params"]["app"].as_str().unwrap_or_default().to_string());
                } else if r["method"] != "panel.lamps" {
                    return Some(r);
                } else {
                    self.lamps.push(r["params"]["set"].clone());
                }
            }
        }
        pub fn answer(&mut self) {
            let id = self.request()["id"].clone();
            self.send(&format!("{}\n", json!({"jsonrpc":"2.0","id":id,"result":{}})));
        }
        pub fn send(&mut self, text: &str) {
            self.writer.write_all(text.as_bytes()).unwrap();
        }
    }

    /// A socket path of the test's own, and a client of it with the engine answering hello.
    fn connected(name: &str) -> (Arc<Client<&'static str>>, FakeEngine, Receiver<String>, UnixListener) {
        let path = std::env::temp_dir().join(format!("oscairn-ui-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let (on, rx) = events();
        let client = Client::start(path, on).unwrap();
        let mut engine = FakeEngine::new(listener.accept().unwrap().0);
        engine.answer(); // session.hello
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "connected");
        (client, engine, rx, listener)
    }

    // A request the engine is slow to answer keeps the connection: the late answer arrives and
    // later requests still work. Then the engine closing it is reported as Lost.
    #[test]
    fn slow_answer_keeps_the_connection() {
        let (client, mut engine, rx, _l) = connected("slow");
        assert!(client.send("slow", "library.load", json!({"id":"x"})));
        std::thread::sleep(Duration::from_millis(1500)); // past LocalClient's 1 s deadline
        assert!(client.waiting(|_| true).unwrap() >= Duration::from_millis(1400) && client.connected());
        engine.answer();
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "slow:ok");
        assert!(client.send("next", "library.query", json!({})));
        engine.answer();
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "next:ok");
        assert!(client.waiting(|_| true).is_none());
        drop(engine);
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "lost");
    }

    // Garbage, half-formed and stray documents are passed over; errors keep their code;
    // notifications come through.
    #[test]
    fn garbage_is_passed_over() {
        let (client, mut engine, rx, _l) = connected("garbage");
        assert!(client.send("real", "setlists.get", json!({"id":"s"})));
        let id = engine.request()["id"].clone();
        engine.writer.write_all(b"\xff\xfe not utf-8\n").unwrap();
        engine.send("{not json\n");
        engine.send("[1,2,3]\n");
        engine.send("{\"jsonrpc\":\"2.0\",\"result\":{}}\n"); // no id
        engine.send("{\"jsonrpc\":\"2.0\",\"id\":999999,\"result\":{}}\n"); // nobody asked
        engine.send("{\"jsonrpc\":\"2.0\",\"method\":\"status\",\"params\":7}\n");
        engine.send(&format!("{}\n", json!({"jsonrpc":"2.0","id":id,"error":{"code":-32009}}))); // busy, no message
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "status");
        // (a busy answer that names nothing is only its reply)
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "real:-32009");
        assert!(client.send("after", "library.query", json!({})));
        engine.answer();
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "after:ok");
    }

    // A busy answer names the long request it is busy with, and a screen that shows it says it in the player's words.
    #[test]
    fn a_busy_answer_names_what_the_engine_is_busy_with() {
        let (client, mut engine, rx, _l) = connected("busy");
        assert!(client.send("edit", "scenes.select", json!({})));
        let id = engine.request()["id"].clone();
        engine.send(&format!("{}\n", json!({"jsonrpc":"2.0","id":id,"error":{"code":-32009,"message":"The engine is busy (library.load); this did not run. Ask again when it is done.","data":{"busy":"library.load","ms":800}}})));
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "busy:library.load");
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "edit:-32009");
        assert!(is_load("library.load") && is_load("performance.prepare") && !is_load("packages.install"));
        let busy = Error { code: BUSY, message: busy_message("library.load"), data: Default::default() };
        assert_eq!(refusal(&busy), "Still opening a Performance. Try again in a moment.", "no \"refused\", no method name");
        assert_eq!(refusal(&Error { code: -32602, message: "no room".into(), data: Default::default() }), "The engine refused: no room");
    }

    // The engine gone in the middle of a reply: the request out fails, then the connection is
    // lost, and it is made again once the engine is back.
    #[test]
    fn dropped_mid_reply_then_reconnected() {
        let (client, mut engine, rx, listener) = connected("cut");
        assert!(client.send("cut", "library.load", json!({"id":"x"})));
        let id = engine.request()["id"].clone();
        engine.send(&format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"resu"));
        engine.writer.shutdown(std::net::Shutdown::Both).unwrap(); // the drop's error is not heard
        drop(engine);
        // A loaded runner's time, not the client's. On Windows runners it has not come in 20 s, cause not known: which side waits is said.
        let cut = rx.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|e| panic!("{e}: the client {} the close", if client.connected() { "has not seen" } else { "has seen" }));
        assert_eq!(cut, "cut:0");
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "lost");
        assert!(!client.send("none", "library.load", json!({})));
        let mut engine = FakeEngine::new(listener.accept().unwrap().0);
        engine.answer();
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "connected");
    }

    // A line past the bound drops the connection rather than growing without end.
    #[test]
    fn endless_line_is_cut() {
        let (_client, mut engine, rx, _l) = connected("endless");
        let chunk = "x".repeat(64 << 10);
        std::thread::spawn(move || while engine.writer.write_all(chunk.as_bytes()).is_ok() {});
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), "lost");
    }

    // No engine yet: said, and tried again each second until it is there.
    #[test]
    fn waits_for_the_engine() {
        let path = std::env::temp_dir().join(format!("oscairn-ui-absent-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (on, rx) = events();
        let client = Client::start(path.clone(), on).unwrap();
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), "lost");
        assert!(!client.send("early", "library.query", json!({})));
        let listener = UnixListener::bind(&path).unwrap();
        let mut engine = FakeEngine::new(listener.accept().unwrap().0);
        engine.answer();
        while rx.recv_timeout(WAIT).unwrap() != "connected" {}
        let _ = std::fs::remove_file(&path);
    }

    // The long requests that open a Performance, and only those, are loads: exact names, no empty
    // or near-miss method.
    #[test]
    fn is_load_recognizes_each_load_and_no_other_name() {
        for m in ["library.load", "performance.load", "performance.new", "performance.prepare", "performance.reopen"] {
            assert!(is_load(m), "{m} is a load");
        }
        for m in ["", "perf", "performance.", "performance.prepares", "library.Load", "library.load ", "audition", "scenes.select", "packages.install", "library.save"] {
            assert!(!is_load(m), "{m:?} is not a load");
        }
    }

    // A busy answer's message is the player's words for a load, the engine's own otherwise.
    #[test]
    fn busy_message_tells_the_player_for_a_load_else_the_engine() {
        assert_eq!(busy_message("library.load"), "Still opening a Performance. Try again in a moment.");
        assert_eq!(busy_message("performance.reopen"), "Still opening a Performance. Try again in a moment.");
        assert_eq!(busy_message(""), "The engine is busy. Try again in a moment.");
        assert_eq!(busy_message("scenes.select"), "The engine is busy. Try again in a moment.");
    }

    // A request refused as busy keeps its message exactly (a load's already the player's words, any
    // other the engine's); any other error says the engine's reason, prefixed.
    #[test]
    fn refusal_in_each_kind_of_answer_keeps_its_own_words() {
        let load = Error { code: BUSY, message: busy_message("library.load"), data: Default::default() };
        assert_eq!(refusal(&load), "Still opening a Performance. Try again in a moment.", "a busy load names no method, says no \"refused\"");
        let other = Error { code: BUSY, message: busy_message("scenes.select"), data: Default::default() };
        assert_eq!(refusal(&other), "The engine is busy. Try again in a moment.", "a busy non-load keeps the engine's calm words");
        assert_eq!(refusal(&Error { code: -32602, message: "no room".into(), data: Default::default() }), "The engine refused: no room");
    }
}
