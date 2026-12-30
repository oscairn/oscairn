// SPDX-License-Identifier: AGPL-3.0-or-later
//! The local server over real sockets, ported from core/control/tests/local_socket.cpp (control-local-stream): grants, app
//! reservations and letting go, connections handed over, app budgets and shares of the host's queue, and a controller that
//! leaves or dies while audio plays. Framing, pressure, client failures, the managed engine's lifetime and the relay's
//! basics are tests of src/local_socket.rs; what checks only the C++ client (RemoteControl) stays with the C++ test.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#![cfg_attr(not(unix), allow(dead_code, unused_imports))] // what only the apps.connect tests use (#167)

use oscairn_control::local_socket::{LocalClient, LocalServer, MAX_REQUESTS_PER_APP};
use oscairn_control::local_transport::socket_pair;
use oscairn_control::session::{GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::Session;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);

/// The data folder is the process's: one test at a time.
static HOME: Mutex<()> = Mutex::new(());

/// A Session and its server on a data folder of their own, polled by hand: the server's clock is real time plus `skipped`.
struct Rig {
    server: LocalServer,
    session: Session,
    began: Instant,
    skipped: Duration,
    home: PathBuf,
    _one: MutexGuard<'static, ()>,
}
impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// A client and what it heard: notifications, and replies nobody waited for.
#[derive(Default)]
struct Client {
    local: LocalClient,
    heard: Vec<String>,
}
impl Client {
    fn read(&mut self) -> std::io::Result<()> {
        self.local.poll()?;
        self.heard.extend(self.local.take_notifications());
        Ok(())
    }
    fn send(&mut self, method: &str, params: &str) -> u64 {
        self.local.send(method, params, SECOND).unwrap()
    }
    /// The newest notification with `text`, all heard before it forgotten.
    fn newest(&mut self, text: &str) -> Option<String> {
        let at = self.heard.iter().rposition(|n| n.contains(text))?;
        self.heard.drain(..=at).next_back()
    }
}

fn number(text: &str, field: &str) -> Option<u64> {
    let (_, rest) = text.split_once(&format!("\"{field}\":"))?;
    rest[..rest.find(|c: char| !c.is_ascii_digit())?].parse().ok()
}

fn rig(name: &str) -> Rig {
    let one = HOME.lock().unwrap_or_else(PoisonError::into_inner);
    let home = std::env::temp_dir().canonicalize().unwrap().join(format!("oscairn-stream-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &home);
    let session = Session::new(48000.0, 64).unwrap();
    Rig { server: LocalServer::new(), session, began: Instant::now(), skipped: SECOND, home, _one: one }
}

impl Rig {
    fn now(&self) -> Duration {
        self.began.elapsed() + self.skipped
    }
    fn tick(&mut self) {
        let now = u64::try_from(self.now().as_nanos()).unwrap();
        self.server.poll(&mut self.session, now);
        self.session.service().unwrap();
    }
    fn client(&mut self) -> Client {
        let (server, client) = socket_pair().unwrap();
        assert!(self.server.adopt(server));
        let mut c = Client::default();
        c.local.adopt(client).unwrap();
        c
    }
    /// A request and its reply, asked again when refused as busy (-32009, it did not run: another's save took over 25 ms);
    /// the other clients read nothing meanwhile.
    fn call(&mut self, c: &mut Client, method: &str, params: &str) -> String {
        loop {
            let reply = self.call_once(c, method, params);
            if !reply.contains("-32009") {
                return reply;
            }
        }
    }
    fn call_once(&mut self, c: &mut Client, method: &str, params: &str) -> String {
        // A large request goes in parts, as the server reads.
        let id = std::thread::scope(|scope| {
            let sending = scope.spawn(|| c.send(method, params));
            while !sending.is_finished() {
                self.tick();
                std::thread::yield_now();
            }
            sending.join().unwrap()
        });
        let reply = format!(r#"{{"jsonrpc":"2.0","id":{id},"#);
        for _ in 0..2000 {
            self.tick();
            c.read().unwrap();
            if let Some(at) = c.heard.iter().position(|n| n.starts_with(&reply)) {
                return c.heard.remove(at);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        String::from("no reply")
    }
    /// An app's connection, as its host asks for it, or its own further one.
    fn connection(&mut self, from: &mut Client, params: &str) -> Client {
        let reply = self.call(from, "apps.connect", params);
        assert!(number(&reply, "connection").is_some(), "{reply}");
        let mut c = Client::default();
        c.local.adopt(from.local.take_descriptor().unwrap()).unwrap();
        c
    }
    fn skip(&mut self, by: Duration) {
        self.skipped += by;
        self.tick();
    }
    /// The server sees that a client left.
    fn left(&mut self, clients: usize) {
        for _ in 0..1000 {
            self.tick();
            if self.server.clients() == clients {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(self.server.clients(), clients, "clients left");
    }
}

/// RFC 0022 step 4: an app's connection may do what its host granted and no more, names no file path but the library's
/// own, and its own connections keep its grant; the host's stays trusted.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn an_apps_grant_over_its_connections() {
    let mut r = rig("grants");
    let mut host = r.client();
    assert!(r.call(&mut host, "apps.connect", r#"{"app":"com.example.library","permissions":["library","bogus"]}"#).contains("Unknown permission"));
    let mut app = r.connection(&mut host, r#"{"app":"com.example.library","permissions":["library"]}"#);
    for method in ["graph.get", "params.list"] {
        let reply = r.call(&mut app, method, "{}");
        assert!(reply.contains("-32008") && reply.contains(&format!("{method} needs the play or edit permission")) && reply.contains(r#""permissions":["play","edit"]"#), "{reply}");
    }
    for (method, params, needs) in [
        ("graph.add", r#"{"path":"/x.clap"}"#, "edit"),
        ("params.set", r#"{"values":[{"node":1,"param":1,"value":0.5}]}"#, "edit"),
        ("packages.install", r#"{"source":"https://example.com","id":"x"}"#, "system"),
        ("trust.set", r#"{"id":"x"}"#, "system"),
        ("engine.timing", "{}", "system"),
    ] {
        let reply = r.call(&mut app, method, params);
        assert!(reply.contains(&format!("{method} needs the {needs} permission")), "{reply}");
    }
    assert!(r.call(&mut app, "library.query", "{}").contains(r#""items":[]"#));
    // Moving sounds to a newer plugin version is the library's (RFC 0043), not an editor's.
    let mut editor = r.connection(&mut host, r#"{"app":"com.example.editor","permissions":["edit"]}"#);
    let refused = r.call(&mut editor, "versions.plan", r#"{"plugin":{"format":"clap","id":"x","version":"1"},"to":"2","scope":{"all":true}}"#);
    assert!(refused.contains("-32008") && refused.contains("versions.plan needs the library permission"), "{refused}");
    assert!(r.call(&mut app, "versions.moves", "{}").contains(r#""moves":[]"#));
    assert!(r.call(&mut app, "subscribe", r#"{"topics":["status","transport"]}"#).contains("transport needs the play or edit permission"));
    assert!(r.call(&mut app, "subscribe", r#"{"topics":["status"]}"#).contains("accepted"));
    assert!(r.call(&mut app, "session.status", "{}").contains(r#""result""#) && r.call(&mut app, "session.hello", "{}").contains("protocolVersion"), "every app reads what it draws");
    assert!(r.call(&mut app, "debug.anything", "{}").contains("debug.anything is not open to apps"));

    // Paths: none but a Performance in the library, for reading it.
    assert!(r.call(&mut host, "library.save", r#"{"name":"Friday"}"#).contains(r#""id""#));
    let listed = r.call(&mut host, "library.query", "{}");
    let path = listed.split(r#""path":""#).nth(1).unwrap().split('"').next().unwrap().to_owned();
    let mut prepare = |method: &str, directory: &str| r.call(&mut app, method, &format!(r#"{{"directory":"{directory}"}}"#));
    assert!(prepare("performance.prepare", &path).contains(r#""result""#), "a library Performance's folder is named");
    for (method, directory) in [("performance.prepare", format!("{path}/../..")), ("performance.prepare", "/tmp".into()), ("performance.save", path.clone())] {
        let reply = prepare(method, &directory);
        assert!(reply.contains("takes no file path"), "{method} {directory}: {reply}");
    }

    // Its own connections keep its grant: never wider. The host is trusted.
    assert!(r.call(&mut app, "apps.connect", r#"{"permissions":["system"]}"#).contains("keep its own"));
    let mut own = r.connection(&mut app, "{}");
    assert!(r.call(&mut own, "trust.list", "{}").contains("needs the system permission") && r.call(&mut own, "library.query", "{}").contains(r#""items""#));
    assert!(r.call(&mut host, "graph.get", "{}").contains("nodes") && r.call(&mut host, "trust.list", "{}").contains(r#""result""#));
    assert!(r.call(&mut host, "debug.anything", "{}").contains("Method not found"));
    for bad in [r#"{"reset":1}"#, r#"{"clear":true}"#] {
        assert!(r.call(&mut host, "engine.timing", bad).contains("-32602"), "{bad}");
    }
}

/// A plugin's UI (RFC 0048): its host binds its connection to the plugin's node, and it reaches that node's parameters
/// and UI channels alone, never another node, the graph, subscriptions or a further connection.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn a_plugin_uis_connection_reaches_its_own_node_only() {
    let mut r = rig("node-scope");
    let mut host = r.client();
    let mut ui = r.connection(&mut host, r#"{"app":"plugin-ui.5","permissions":["play","edit"],"node":5}"#);
    let own = |reply: &str| !reply.contains("reaches its own plugin only");
    // Its own node passes the scope (the method then finds no such node in this empty graph).
    for (method, params) in [("params.list", r#"{"node":5}"#), ("params.set", r#"{"values":[{"node":5,"param":1,"value":0.5}]}"#), ("ui.channels", r#"{"node":5}"#)] {
        let reply = r.call(&mut ui, method, params);
        assert!(own(&reply) && reply.contains("Unknown node"), "{method}: {reply}");
    }
    for (method, params) in [
        ("params.list", r#"{"node":6}"#),
        ("params.list", "{}"),
        ("params.set", r#"{"values":[{"node":5,"param":1,"value":0.5},{"node":6,"param":1,"value":0.5}]}"#),
        ("ui.send", r#"{"node":6,"channel":"x","bytes":[]}"#),
        ("params.list", r#"{"node":"Bass"}"#),
        ("graph.get", "{}"),
        ("notes.send", r#"{"note":60}"#),
        ("subscribe", r#"{"topics":["status"]}"#),
        ("apps.request", r#"{"action":"open","argument":{}}"#),
        ("apps.answer", r#"{"id":1,"result":{}}"#),
    ] {
        let reply = r.call(&mut ui, method, params);
        assert!(reply.contains(r#""error""#) && !reply.contains(r#""result""#), "{method} {params}: {reply}");
    }
    assert!(r.call(&mut ui, "params.list", r#"{"node":"Bass"}"#).contains("-32008"));
    assert!(r.call(&mut ui, "apps.request", r#"{"action":"open","argument":{}}"#).contains("-32008"));
    assert!(!own(&r.call(&mut ui, "graph.get", "{}")) && !own(&r.call(&mut ui, "subscribe", r#"{"topics":["status"]}"#)));
    let further = r.call(&mut ui, "apps.connect", "{}");
    assert!(further.contains(r#""error""#) && !further.contains(r#""result""#), "{further}");
    // Only the host binds a connection to a node; an app's own connections are never bound by it.
    let mut app = r.connection(&mut host, r#"{"app":"com.example.gig","permissions":["edit"]}"#);
    assert!(r.call(&mut app, "apps.connect", r#"{"node":5}"#).contains("Only the host binds"));
    assert!(r.call(&mut host, "apps.connect", r#"{"app":"plugin-ui.6","node":-1}"#).contains("-32602"));
    // Opt-in performance inputs: a plugin UI without `inputs` is refused ui.performance; one with `inputs` gets only those.
    assert!(r.call(&mut ui, "ui.performance", r#"{"node":5,"inputs":["notes"]}"#).contains("-32008"));
    let mut perf_ui = r.connection(&mut host, r#"{"app":"plugin-ui.7","permissions":["play","edit"],"node":7,"inputs":["notes","wheels"]}"#);
    let allowed = r.call(&mut perf_ui, "ui.performance", r#"{"node":7,"inputs":["notes","wheels"]}"#);
    assert!(own(&allowed) && allowed.contains("Unknown node"), "declared inputs pass scope: {allowed}");
    assert!(r.call(&mut perf_ui, "ui.performance", r#"{"node":7,"inputs":["transport"]}"#).contains("-32008"));
    assert!(r.call(&mut perf_ui, "ui.performance", r#"{"node":7,"inputs":["notes","pedals"]}"#).contains("-32008"));
    // Hostile `inputs` on apps.connect are refused.
    assert!(r.call(&mut host, "apps.connect", r#"{"app":"com.example.gig","inputs":["notes"]}"#).contains("-32602"));
    assert!(r.call(&mut host, "apps.connect", r#"{"app":"plugin-ui.8","node":8,"inputs":["audio"]}"#).contains("-32602"));
    assert!(r.call(&mut host, "apps.connect", r#"{"app":"plugin-ui.8","node":8,"inputs":["notes","notes"]}"#).contains("-32602"));
}

/// An app's reservation (RFC 0025) lasts while any connection of its own does, or one is back within the grace, and goes
/// about 3 s after the last closes without memory.closed (an app that died); a shell's launches go with the shell.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn a_reservation_lasts_while_its_app_is_connected() {
    let mut r = rig("reserved");
    let mut host = r.client();
    const ID: &str = r#"{"app":"com.example.setlist"}"#;
    let mut app = r.connection(&mut host, ID);
    let own = r.connection(&mut app, "{}");
    // Pinged and silent: the host hears by how much; its own second connection is not pinged.
    r.skip(2 * SECOND);
    r.skip(2 * SECOND);
    let mut own = own;
    own.read().unwrap();
    assert!(own.heard.is_empty(), "{:?}", own.heard);
    r.call(&mut host, "session.status", "{}");
    let status = host.newest("apps.status").unwrap();
    assert!(number(&status, "silent").unwrap() >= 1900 && status.matches("com.example.setlist").count() == 1, "{status}");

    r.call(&mut host, "memory.launch", r#"{"app":"com.example.setlist","reserve":31457280}"#);
    let mut reserved = |r: &mut Rig, app: &str| r.call(&mut host, "memory.state", "{}").contains(app);
    drop(app);
    r.left(2);
    r.skip(4 * SECOND);
    assert!(reserved(&mut r, "com.example.setlist"), "kept while its second connection is open");
    drop(own);
    r.left(1);
    r.skip(SECOND);
    let again = r.connection(&mut host, ID); // started again at once by its host
    r.skip(4 * SECOND);
    let mut reserved = |r: &mut Rig, app: &str| r.call(&mut host, "memory.state", "{}").contains(app);
    assert!(reserved(&mut r, "com.example.setlist"), "and when it is started again within the grace");
    drop(again);
    r.skip(6 * SECOND); // the server's own copy of a connection never used goes after 5 s
    r.left(1);
    r.skip(2 * SECOND);
    assert!(reserved(&mut r, "com.example.setlist"), "and within the grace");
    r.skip(2 * SECOND);
    assert!(!reserved(&mut r, "com.example.setlist"), "gone without memory.closed, it is released");

    // An app a shell launched in its own process has no connection of its own: a shell killed takes it along.
    let mut shell = r.client();
    r.call(&mut shell, "memory.launch", r#"{"app":"com.example.settings","reserve":1048576}"#);
    r.skip(5 * SECOND);
    assert!(reserved(&mut r, "com.example.settings"), "a shell's launch is reserved");
    drop(shell);
    r.left(1);
    r.skip(SECOND);
    assert!(reserved(&mut r, "com.example.settings"), "and kept within the grace");
    r.skip(3 * SECOND);
    assert!(!reserved(&mut r, "com.example.settings"), "a shell gone without memory.closed releases what it launched");
}

/// Issue 360: an app reserves only itself, the lock and letting go are the host's. An app let go is asked to save (2 s to
/// answer), then its host to close it (3 s), then to kill it.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn an_app_let_go_saves_then_closes_then_is_killed() {
    let mut r = rig("letgo");
    let mut host = r.client();
    let apps = ["com.example.saves", "com.example.silent", "com.example.stays"];
    let mut clients = apps.map(|app| {
        let c = r.connection(&mut host, &format!(r#"{{"app":"{app}","permissions":["play"]}}"#));
        r.call(&mut host, "memory.launch", &format!(r#"{{"app":"{app}","reserve":1048576}}"#));
        c
    });
    let saver = &mut clients[0];
    let id = r#"{"app":"com.example.saves"}"#;
    assert!(r.call(saver, "memory.reserve", r#"{"reason":"playing"}"#).contains(r#""reserved":true"#));
    assert!(r.call(saver, "memory.reserve", r#"{"app":"com.example.stays","reason":"playing"}"#).contains("only itself"));
    assert!(r.call(saver, "memory.lock", id).contains("system"), "the lock is not an app's");
    let state = r.call(&mut host, "memory.state", "{}");
    assert!(state.contains(r#""reason":"playing","locked":false"#), "{state}");
    assert!(r.call(&mut host, "memory.lock", id).contains(r#""locked":true"#) && r.call(&mut host, "memory.state", "{}").contains(r#""locked":true"#));
    assert!(r.call(&mut host, "memory.letGo", id).contains("only the player's override"));
    assert!(r.call(&mut host, "memory.state", "{}").contains(apps[0]), "a reserved, locked app is not let go");

    let began = Instant::now();
    for app in apps {
        let reply = r.call(&mut host, "memory.letGo", &format!(r#"{{"app":"{app}","force":true}}"#));
        assert!(reply.contains(r#""letGo":true"#), "{reply}");
    }
    assert!(began.elapsed() < Duration::from_millis(500), "memory.letGo does not wait for the app");
    // The first app answers that it saved, the host closes the first two when asked, and the last never ends.
    let mut asked: Vec<(String, String, u128)> = Vec::new();
    while began.elapsed() < Duration::from_secs(10) && !asked.iter().any(|a| a.0 == "app.kill") {
        r.tick();
        clients[0].read().unwrap();
        if let Some(n) = clients[0].newest("app.save") {
            let answer = format!(r#"{{"request":{},"result":"saved"}}"#, number(&n, "request").unwrap());
            assert!(r.call(&mut clients[0], "apps.answer", &answer).contains(r#""answered":true"#));
        }
        host.read().unwrap();
        for n in std::mem::take(&mut host.heard) {
            let Some(action) = ["app.close", "app.kill"].into_iter().find(|a| n.contains(*a)) else { continue };
            let app = apps.into_iter().find(|a| n.contains(&format!(r#""argument":"{a}""#))).unwrap();
            asked.push((action.into(), app.into(), began.elapsed().as_millis()));
            if app != apps[2] {
                r.call(&mut host, "apps.answer", &format!(r#"{{"request":{},"result":"ended"}}"#, number(&n, "request").unwrap()));
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let order: Vec<_> = asked.iter().map(|(action, app, _)| (action.as_str(), app.as_str())).collect();
    assert_eq!(order.first(), Some(&("app.close", apps[0])), "{asked:?}");
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, [("app.close", apps[0]), ("app.close", apps[1]), ("app.close", apps[2]), ("app.kill", apps[2])], "the kill is asked only for one that did not end");
    let at = |i: usize| asked[i].2;
    assert!(at(0) < 1500 && at(1) >= 1900 && at(2) >= 1900 && at(2) < 3500 && at(3) >= 4900 && at(3) < 7500, "{asked:?}");
    let state = r.call(&mut host, "memory.state", "{}");
    assert!(!state.contains(apps[0]) && !state.contains(apps[1]), "ended, they hold nothing: {state}");
}

/// A connection handed over works while other sockets of the process close: with no copy held while one was in flight,
/// macOS's kernel took about two in five for garbage and shut it.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn connections_handed_over_while_sockets_close() {
    let mut r = rig("handover");
    let mut host = r.client();
    let mut app = r.connection(&mut host, r#"{"app":"com.example.jobs"}"#);
    let stop = AtomicBool::new(false);
    let lost = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                drop(socket_pair());
            }
        });
        let mut lost = 0;
        for _ in 0..100 {
            app.send("apps.connect", "{}");
            r.tick();
            std::thread::sleep(Duration::from_millis(2)); // in flight meanwhile
            app.read().unwrap();
            let mut job = Client::default();
            job.local.adopt(app.local.take_descriptor().unwrap()).unwrap();
            job.send("session.status", "{}");
            r.tick();
            r.tick();
            lost += i32::from(job.read().is_err() || !job.heard.iter().any(|n| n.contains(r#""result""#)));
            drop(job);
            r.left(2);
        }
        stop.store(true, Ordering::Relaxed);
        lost
    });
    assert_eq!(lost, 0, "of 100 connections handed over");
}

/// RFC 0022 step 4: an app flooding is refused with nothing run, then disconnected with all its connections, while the
/// host's controls and another app at its own pace are answered all through it.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn a_flooding_app_costs_only_itself() {
    let mut r = rig("flood");
    let mut host = r.client();
    let mut flood = r.connection(&mut host, r#"{"app":"com.example.flood","permissions":["library"]}"#);
    let mut own = r.connection(&mut flood, "{}");
    let mut calm = r.connection(&mut host, r#"{"app":"com.example.calm","permissions":["library"]}"#);
    let began = r.now();
    let (mut saves, mut rounds, mut saving) = (0, 0, Vec::new());
    let (mut refused_saves, mut refused_cheap, mut retry) = (0, 0, false);
    // 130 requests each tenth of a second: more than 500 a second, and 50 saves a second.
    while r.server.clients() == 4 && rounds < 100 {
        rounds += 1;
        for i in 0..130 {
            let sent = if i < 5 { flood.local.send("library.save", &format!(r#"{{"name":"flood {saves}","new":true}}"#), SECOND) } else { flood.local.send("session.status", "{}", SECOND) };
            let Ok(id) = sent else { break };
            if i < 5 {
                saves += 1;
                saving.push(format!(r#""id":{id},"#));
            }
            if i % 10 == 9 {
                r.tick(); // before the socket is full
            }
        }
        for _ in 0..20 {
            r.tick();
            let _ = flood.read();
        }
        for n in std::mem::take(&mut flood.heard).iter().filter(|n| n.contains("-32010")) {
            retry |= n.contains(r#""retryMs":"#);
            if saving.iter().any(|id| n.contains(id)) { refused_saves += 1 } else { refused_cheap += 1 }
        }
        for i in 0..16 {
            calm.send(if i == 0 { "session.status" } else { "library.types" }, "{}");
        }
        let mut replies = Vec::new();
        for _ in 0..1000 {
            r.tick();
            calm.read().unwrap();
            replies.extend(std::mem::take(&mut calm.heard).into_iter().filter(|n| n.contains(r#""id":"#)));
            if replies.len() == 16 {
                break;
            }
        }
        assert!(replies.len() == 16 && !replies.iter().any(|n| n.contains("-32010")), "an app within its own budget is not refused during another's flood: {replies:?}");
        assert!(r.call(&mut host, "transport.set", &format!(r#"{{"tempo":{}}}"#, 60 + rounds)).contains(r#""result""#), "nor is the host's control");
        r.skip(Duration::from_millis(100));
    }
    let flooded = (r.now() - began).as_secs_f64();
    // A runner so slow (ThreadSanitizer's) that the app stays within 500 requests and 500 a second more sees only its saves refused.
    // The last round's may not have been read.
    let over = f64::from((rounds - 1) * 125) > 500.0 + 500.0 * flooded;
    assert!(retry && refused_saves > 0 && (refused_cheap > 0 || !over), "both budgets refuse: {refused_saves} saves, {refused_cheap} others, {rounds} rounds in {flooded} s");
    r.left(2); // the host and the calm app
    assert!(own.read().is_err() && flood.read().is_err(), "every connection of the flooding app closes");
    let took = (r.now() - began).as_secs_f64();
    assert!(took >= 3.0, "refused for 3 s first: {took}");
    let held = r.call(&mut host, "library.query", r#"{"limit":1000}"#).matches(r#""path":""#).count();
    assert!(held > 0 && held < saves && held as f64 <= 17.0 + 4.0 * took, "what was refused did not run: {held} of {saves} in {took} s");
}

/// Which requests are expensive: any method not listed as cheap, so 17 of them in one batch are refused for good (no
/// retryMs), whatever the grant: those that load a plugin or a Performance, write, or read the disk on every call.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn methods_are_expensive_unless_listed() {
    let mut r = rig("costly");
    let mut host = r.client();
    let reply = r.call(&mut host, "apps.connect", r#"{"app":"com.example.batch","permissions":["library"]}"#);
    assert!(reply.contains("connection"), "{reply}");
    let mut app = host.local.take_descriptor().unwrap();
    app.set_read_timeout(Some(5 * SECOND)).unwrap();
    app.set_nonblocking(false).unwrap();
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(app.try_clone().unwrap()));
    for method in [
        "library.save", "audition.start", "effects.create", "record.retro", "sounds.select", "presets.list", "audio.devices", "x.unknown", "plugins.list",
        "versions.moves", "keys.list", "setlists.get", "library.query", "trust.list", "packages.repositories", "packages.installed",
    ] {
        let one = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{}}}}"#);
        std::io::Write::write_all(&mut app, format!("[{}]\n", vec![one; 17].join(",")).as_bytes()).unwrap();
        r.tick();
        r.tick();
        let reply = lines.by_ref().map(Result::unwrap).find(|l| !l.contains("apps.ping")).unwrap();
        assert!(reply.matches("-32010").count() == 17 && !reply.contains("retryMs"), "{method}: {reply}");
    }
}

/// An app's expensive requests run one per poll, over all its connections, so the host never waits behind several.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn one_expensive_request_per_poll() {
    let mut r = rig("burst");
    let mut host = r.client();
    let mut first = r.connection(&mut host, r#"{"app":"com.example.twin","permissions":["library"]}"#);
    let mut second = r.connection(&mut first, "{}");
    r.tick();
    const SAVE: &str = r#"{"name":"twin","new":true}"#;
    // Until each connection's saves are answered: how many a poll ran. One that came during another's of over 25 ms is
    // refused as busy, not run, and asked again.
    let mut ran = |on_first: i32, on_second: i32| {
        let mut clients = [(&mut first, on_first), (&mut second, on_second)];
        for (c, n) in &mut clients {
            for _ in 0..*n {
                c.send("library.save", SAVE);
            }
        }
        let (mut left, mut most, deadline) = (on_first + on_second, 0, Instant::now() + 30 * SECOND);
        while left > 0 && Instant::now() < deadline {
            r.tick();
            let mut now = 0;
            for (c, _) in &mut clients {
                c.read().unwrap();
                for reply in std::mem::take(&mut c.heard).iter().filter(|n| n.contains(r#""id":"#)) {
                    if reply.contains("-32009") {
                        c.send("library.save", SAVE);
                    } else {
                        assert!(reply.contains(r#""result""#), "{reply}");
                        now += 1;
                    }
                }
            }
            left -= now;
            most = now.max(most);
        }
        (left, most)
    };
    assert_eq!(ran(3, 0), (0, 1), "of one connection's");
    assert_eq!(ran(2, 2), (0, 1), "of two connections'");
}

/// 16 KiB of line breaks, sent as 2 bytes each and relayed as 6: about 96 KiB a notice.
fn breaks() -> String {
    "\\n".repeat(16384)
}

/// What an app asks of its host costs the app, never the host's connection: no more than 16 wait for an answer, and none
/// is queued past the app's share of the host's queue; another app's still goes.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn an_apps_requests_cost_the_app() {
    let mut r = rig("requests");
    let mut host = r.client();
    let mut app = r.connection(&mut host, r#"{"app":"com.example.flood"}"#);
    let mut other = r.connection(&mut host, r#"{"app":"com.example.other"}"#);
    let big = format!(r#"{{"action":"x.flood","argument":"{}"}}"#, breaks());
    let replies: Vec<_> = (0..16).map(|_| r.call(&mut app, "apps.request", &big)).collect();
    let mut asked: Vec<_> = replies.iter().filter_map(|n| number(n, "request")).collect();
    let full = replies.iter().filter(|n| n.contains("not reading")).count();
    assert!(!asked.is_empty() && full > 0 && asked.len() + full == 16, "{} taken, {full} refused", asked.len());
    let reply = r.call(&mut other, "apps.request", &big);
    assert!(number(&reply, "request").is_some(), "another app has its own share: {reply}");
    assert!(r.call(&mut host, "session.status", "{}").contains(r#""result""#), "the host, reading nothing meanwhile, stays connected");
    // Read now, the host's queue has room again; the app may still have only so many waiting.
    let last = loop {
        let reply = r.call(&mut app, "apps.request", r#"{"action":"x.small"}"#);
        match number(&reply, "request") {
            Some(n) => asked.push(n),
            None => break reply,
        }
    };
    assert!(last.contains("16 requests waiting") && asked.len() == MAX_REQUESTS_PER_APP, "{} waiting: {last}", asked.len());
    r.call(&mut host, "apps.answer", &format!(r#"{{"request":{}}}"#, asked[0]));
    assert!(number(&r.call(&mut app, "apps.request", r#"{"action":"x.small"}"#), "request").is_some(), "one answered, the app may ask again");
}

/// An app's answers cost it as its requests do; a refused answer may be given again once the host reads.
#[test]
#[cfg(unix)] // apps.connect hands a connection over, not on Windows yet (#167)
fn an_apps_answers_cost_the_app() {
    let mut r = rig("answers");
    let mut host = r.client();
    let mut app = r.connection(&mut host, r#"{"app":"com.example.answers"}"#);
    let asked: Vec<_> = (0..16).map(|_| number(&r.call(&mut host, "apps.request", r#"{"app":"com.example.answers","action":"x.ask"}"#), "request").unwrap()).collect();
    let breaks = breaks();
    let (mut taken, mut refused) = (0, Vec::new());
    for n in asked {
        let reply = r.call(&mut app, "apps.answer", &format!(r#"{{"request":{n},"result":"{breaks}"}}"#));
        if reply.contains("not reading") {
            refused.push(n);
        } else if reply.contains(r#""answered":true"#) {
            taken += 1;
        }
    }
    assert!(taken > 0 && !refused.is_empty() && taken + refused.len() == 16, "{taken} taken, {} refused", refused.len());
    assert!(r.call(&mut host, "session.status", "{}").contains(r#""result""#), "the host stays connected");
    let again = r.call(&mut app, "apps.answer", &format!(r#"{{"request":{},"result":"done"}}"#, refused[0]));
    assert!(again.contains(r#""answered":true"#), "{again}");
}

/// The controller in a process of its own (`a_controller_that_dies`): edits, then waits to be killed.
#[test]
fn controller_process() {
    let Some(path) = std::env::var_os("OSCAIRN_TEST_STREAM_CONTROLLER") else { return };
    let mut c = LocalClient::new();
    c.connect(Path::new(&path)).unwrap();
    for (method, params) in [
        ("params.set", r#"{"values":[{"node":"synth","param":1,"value":0.83}]}"#),
        ("notes.send", r#"{"on":true,"key":60}"#),
        ("transport.set", r#"{"playing":true}"#),
    ] {
        assert!(c.call(method, params, 5 * SECOND).unwrap().contains(r#""result""#));
    }
    std::thread::sleep(60 * SECOND);
}

/// A controller in another process is killed: the note it held is let go (#328), a note played after it sounds, its connection is
/// collected, and a new controller finds the state and plays.
#[test]
#[cfg(unix)] // its socket folder's mode, and the controller's end by signal 9
fn a_controller_that_dies() {
    let Some(plugin) = std::env::var("OSCAIRN_TEST_CONTROL").ok().filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_CONTROL not set: skipped");
        return;
    };
    use std::os::unix::process::ExitStatusExt;
    let mut r = rig("crash");
    let mut audio = r.session.take_audio().unwrap();
    let node = r.session.add("synth", &plugin, "").unwrap();
    r.session.connect_notes(GRAPH_INPUT, node).unwrap();
    r.session.connect_audio(node, GRAPH_OUTPUT).unwrap();
    r.session.commit().unwrap();
    let mut render = |r: &mut Rig| {
        r.tick();
        let (mut left, mut right) = ([0f32; 64], [0f32; 64]);
        assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64));
        left[0]
    };
    // A socket's path is short, and its folder private.
    let folder = PathBuf::from("/tmp").canonicalize().unwrap().join(format!("oscairn-ctl-{}", std::process::id()));
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&folder).unwrap();
    let socket = folder.join("s");
    r.server.listen(&socket).unwrap();
    let mut controller = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "controller_process"])
        .env("OSCAIRN_TEST_STREAM_CONTROLLER", &socket)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + 15 * SECOND;
    while !r.session.transport_state().playing && Instant::now() < deadline {
        render(&mut r);
        std::thread::yield_now();
    }
    controller.kill().unwrap();
    assert_eq!(controller.wait().unwrap().signal(), Some(9), "it died abruptly");
    assert!(r.session.transport_state().playing, "the controller made its edits");
    assert_eq!(render(&mut r), 0.0, "the note it held is let go");
    r.session.note(true, 64, 1.0, 0).unwrap();
    for i in 0..100 {
        let level = render(&mut r);
        assert!(level > 0.82, "audio plays on, block {i}: {level}");
    }
    assert_eq!(r.server.clients(), 0, "its connection is collected");
    let mut next = Client::default();
    next.local.connect(&socket).unwrap();
    let _ = std::fs::remove_dir_all(&folder);
    assert!(r.call(&mut next, "params.get", r#"{"values":[{"node":"synth","param":1}]}"#).contains("0.83"));
    assert!(r.call(&mut next, "transport.get", "{}").contains(r#""playing":true"#));
    r.call(&mut next, "notes.send", r#"{"on":false,"key":64}"#);
    assert_eq!(render(&mut r), 0.0, "the note is released");
}

/// A controller that disconnects cleanly (local_socket.cpp's clientAndReconnect): its replies come with notifications between,
/// the note it held is let go (#328), a note played after it sounds with its value, and a controller that connects then finds the
/// state and plays.
#[test]
fn a_controller_that_disconnects_cleanly() {
    let Some(plugin) = std::env::var("OSCAIRN_TEST_CONTROL").ok().filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_CONTROL not set: skipped");
        return;
    };
    let mut r = rig("reconnect");
    let mut audio = r.session.take_audio().unwrap();
    let node = r.session.add("synth", &plugin, "").unwrap();
    r.session.connect_notes(GRAPH_INPUT, node).unwrap();
    r.session.connect_audio(node, GRAPH_OUTPUT).unwrap();
    r.session.commit().unwrap();
    let mut render = |r: &mut Rig| {
        r.tick();
        let (mut left, mut right) = ([0f32; 64], [0f32; 64]);
        assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64));
        left[0]
    };
    let mut client = r.client();
    assert!(r.call(&mut client, "session.hello", "{}").contains(r#""protocolVersion":1"#), "hello over a socket");
    r.call(&mut client, "subscribe", r#"{"topics":["transport","params.changed"]}"#);
    r.call(&mut client, "params.set", r#"{"values":[{"node":"synth","param":1,"value":0.7}]}"#);
    r.call(&mut client, "notes.send", r#"{"on":true,"key":60}"#);
    r.call(&mut client, "transport.get", "{}");
    client.read().unwrap();
    assert!(!client.heard.is_empty(), "notifications interleaved with replies");
    assert!(render(&mut r) > 0.69, "its note plays");
    drop(client);
    assert_eq!(render(&mut r), 0.0, "the note it held is let go");
    r.session.note(true, 64, 1.0, 0).unwrap();
    for i in 0..100 {
        let level = render(&mut r);
        assert!(level > 0.69, "audio continues when the controller disconnects, block {i}: {level}");
    }
    assert_eq!(r.server.clients(), 0, "its connection is collected");
    let mut next = r.client();
    assert!(r.call(&mut next, "params.get", r#"{"values":[{"node":"synth","param":1}]}"#).contains("0.7"), "a reconnected client sees the existing state");
    r.call(&mut next, "notes.send", r#"{"on":false,"key":64}"#);
    assert_eq!(render(&mut r), 0.0, "the reconnected controller releases the held note");
}
