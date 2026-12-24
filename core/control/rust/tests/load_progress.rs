//! Issue #20: a Performance load tells its name and how many plugins are in as it runs, to every connection following
//! `status`, the asker's before its reply, and `session.status` says it meanwhile. Its own process: the environment is set.
#![allow(clippy::unwrap_used, clippy::panic)]
use oscairn_control::json::{self, Value};
use oscairn_control::{LocalClient, LocalServer, Session};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(30);

fn client(server: &mut LocalServer) -> LocalClient {
    let (ours, theirs) = oscairn_control::local_transport::socket_pair().unwrap();
    assert!(server.adopt(ours));
    let mut c = LocalClient::new();
    c.adopt(theirs).unwrap();
    c
}

/// A Session given the plugin's build, which a Performance's load then takes.
fn session(plugin: &str) -> Session {
    let mut s = Session::new(48000.0, 64).unwrap();
    let n = s.add("given", plugin, "org.kick.test.memory").unwrap();
    s.remove(n, false).unwrap();
    s.commit().unwrap();
    s
}

/// `work` on a thread of its own while the server is polled.
fn polled<R: Send>(server: &mut LocalServer, s: &mut Session, work: impl FnOnce() -> R + Send) -> R {
    std::thread::scope(|scope| {
        let w = scope.spawn(work);
        while !w.is_finished() {
            server.poll(s, 0);
            std::thread::sleep(Duration::from_millis(1));
        }
        w.join().unwrap()
    })
}

/// The `performance.loading` among `lines`, as (name, step, loaded, total).
fn steps(lines: &[String]) -> Vec<(String, String, u32, u32)> {
    let read = |line: &String| {
        let doc = json::parse(line.as_bytes()).unwrap();
        if doc.member("method") != Some(&Value::String("performance.loading".into())) {
            return None;
        }
        let p = doc.member("params").unwrap();
        let word = |k: &str| if let Some(Value::String(s)) = p.member(k) { s.clone() } else { panic!("{line}") };
        let number = |k: &str| if let Some(Value::Number(n)) = p.member(k) { n.parse().unwrap() } else { panic!("{line}") };
        Some((word("name"), word("step"), number("loaded"), number("total")))
    };
    lines.iter().filter_map(read).collect()
}

fn expected(name: &str, total: u32, of: &[(&str, u32)]) -> Vec<(String, String, u32, u32)> {
    of.iter().map(|&(step, loaded)| (name.to_owned(), step.to_owned(), loaded, total)).collect()
}

/// What `c` hears of a load, and when, until it is done; and `session.status` as it asked it with one plugin in.
fn watch(c: &mut LocalClient) -> (Vec<(Instant, String)>, String) {
    let (mut heard, mut status) = (Vec::new(), String::new());
    let began = Instant::now();
    while !heard.iter().any(|(_, l): &(Instant, String)| l.contains(r#""done""#)) && began.elapsed() < LONG {
        c.poll().unwrap();
        heard.extend(c.take_notifications().into_iter().map(|l| (Instant::now(), l)));
        // Between two plugins it may be refused as busy: asked again.
        if !status.contains("result") && heard.iter().any(|(_, l)| l.contains(r#""loaded":1"#)) {
            status = c.call("session.status", "{}", LONG).unwrap();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    (heard, status)
}

/// From the first of `heard` that says `from` to the first that says `to`.
fn between(heard: &[(Instant, String)], from: &str, to: &str) -> Duration {
    let when = |n: &str| heard.iter().find(|(_, l)| l.contains(n)).unwrap().0;
    when(to) - when(from)
}

#[test]
fn a_load_tells_how_far_it_is() {
    let Some(plugin) = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_MEMORY not set: skipped");
        return;
    };
    let root = std::env::temp_dir().join(format!("oscairn-load-progress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", root.join("home")); // never the user's own data folder
    let save = |name: &str, count: u32| {
        let mut s = Session::new(48000.0, 64).unwrap();
        for i in 0..count {
            s.add(&format!("{name}{i}"), &plugin, "org.kick.test.memory").unwrap();
        }
        s.commit().unwrap();
        let at = root.join(name).to_string_lossy().into_owned();
        s.save_performance(&at).unwrap();
        let file = root.join(name).join("performance.json");
        let doc = std::fs::read_to_string(&file).unwrap();
        let at_name = doc.find("\"info\"").and_then(|i| doc.get(i..)?.find("\"name\":").map(|j| i + j + 7)).unwrap();
        let end = at_name + doc.get(at_name + 1..).unwrap().find('"').unwrap() + 2;
        std::fs::write(&file, format!("{}\"Dusk {name}\"{}", doc.get(..at_name).unwrap(), doc.get(end..).unwrap())).unwrap();
        at
    };
    let (a, b) = (save("a", 3), save("b", 4));
    // Each plugin allocates over 200 ms, as a sampler reading its samples (the fixture reads it with getenv).
    std::env::set_var("KICK_FIXTURE_MEMORY_SLOW_MS", "200");
    let mut s = session(&plugin);
    let mut server = LocalServer::new();
    let (mut asks, mut follows, mut other) = (client(&mut server), client(&mut server), client(&mut server));
    polled(&mut server, &mut s, || {
        asks.call("performance.reopen", "{}", LONG).unwrap(); // from here what opens is remembered
        for c in [&mut asks, &mut follows] {
            c.call("subscribe", r#"{"topics":["status"]}"#, LONG).unwrap();
        }
    });
    let load = |directory: &str| format!(r#"{{"directory":{}}}"#, json::quote(directory));
    let whole = [("preparing", 0), ("plugins", 0), ("plugins", 1), ("plugins", 2), ("opening", 3), ("done", 3)];
    let four = [("preparing", 0), ("plugins", 0), ("plugins", 1), ("plugins", 2), ("plugins", 3), ("opening", 4), ("done", 4)];

    let id = asks.send("performance.load", &load(&a), LONG).unwrap();
    let (reply, heard, status) = polled(&mut server, &mut s, || {
        std::thread::scope(|scope| {
            let watching = scope.spawn(|| watch(&mut follows));
            let reply = asks.wait(id, LONG).unwrap();
            let (heard, status) = watching.join().unwrap();
            (reply, heard, status)
        })
    });
    assert!(reply.contains(r#""loaded":true"#), "{reply}");
    assert_eq!(s.engine_timing(false).open.loaded, 3);
    let lines: Vec<String> = heard.iter().map(|h| h.1.clone()).collect();
    assert_eq!(steps(&lines), expected("Dusk a", 3, &whole), "another client");
    assert_eq!(steps(&asks.take_notifications()), expected("Dusk a", 3, &whole), "the one that asked");
    assert!(status.contains(r#""loading":{"name":"Dusk a","step":"plugins","loaded":1,"total":3}"#), "{status}");
    // As it goes, not all at the end: a plugin apart, 200 ms.
    assert!(between(&heard, r#""loaded":1"#, r#""loaded":2"#) > Duration::from_millis(100));

    // Three taken over and one loaded: those taken get their states last and are counted then, not while the other loads.
    let mut audio = s.take_audio().unwrap();
    let (mut left, mut right) = ([0f32; 64], [0f32; 64]);
    for _ in 0..2400 {
        s.service().unwrap();
        audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64); // three seconds of silence: free to take
    }
    let id = asks.send("performance.load", &load(&b), LONG).unwrap();
    let (heard, _) = polled(&mut server, &mut s, || watch(&mut follows));
    polled(&mut server, &mut s, || asks.wait(id, LONG).unwrap());
    assert_eq!((s.engine_timing(false).open.reused, s.engine_timing(false).open.loaded), (3, 1));
    assert_eq!(steps(&asks.take_notifications()), expected("Dusk b", 4, &four));
    assert!(between(&heard, r#""step":"plugins""#, r#""loaded":1"#) > Duration::from_millis(100));

    // Refused: over all the same. At rest nothing says loading, and one that does not follow `status` heard none of it.
    let (status, refused) = polled(&mut server, &mut s, || {
        let file = std::path::Path::new(&a).join("performance.json");
        let doc = std::fs::read_to_string(&file).unwrap();
        assert!(doc.contains("\"wires\":"));
        std::fs::write(&file, doc.replacen("\"wires\":", "\"wired\":", 1)).unwrap();
        let refused = asks.call("performance.load", &load(&a), LONG).unwrap();
        (other.call("session.status", "{}", LONG).unwrap(), refused)
    });
    assert!(refused.contains("-32005"), "{refused}");
    assert_eq!(steps(&asks.take_notifications()), expected("Dusk a", 3, &[("preparing", 0), ("done", 0)]));
    assert!(!status.contains(r#""loading""#), "{status}");
    assert!(steps(&other.take_notifications()).is_empty());

    // The last one reopened at the start prepares it and then opens it: one load, told once.
    let mut s = session(&plugin);
    let mut server = LocalServer::new();
    let mut asks = client(&mut server);
    let reply = polled(&mut server, &mut s, || {
        asks.call("subscribe", r#"{"topics":["status"]}"#, LONG).unwrap();
        asks.call("performance.reopen", "{}", LONG).unwrap()
    });
    assert!(reply.contains(r#""notice":"""#), "{reply}");
    assert_eq!(steps(&asks.take_notifications()), expected("Dusk b", 4, &four));
    let _ = std::fs::remove_dir_all(&root);
}
