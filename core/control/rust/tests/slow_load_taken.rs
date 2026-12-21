//! A taken-over Performance is restored without opening a LoadWindow (performance.cpp:2060-2078,2437).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
use oscairn_control::{json, LocalClient, LocalServer, Session};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const SECOND: Duration = Duration::from_secs(2);

fn connected_client(server: &mut LocalServer) -> LocalClient {
    let (server_end, client_end) = oscairn_control::local_transport::socket_pair().unwrap();
    assert!(server.adopt(server_end));
    let mut client = LocalClient::new();
    client.adopt(client_end).unwrap();
    client
}

struct Folder(PathBuf);
impl Folder {
    fn new() -> Self {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("oscairn-slow-load-taken-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
    fn child(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn set_slow(value: Option<&str>) {
    #[cfg(windows)]
    #[allow(unsafe_code)]
    {
        extern "C" {
            fn _putenv_s(name: *const std::ffi::c_char, value: *const std::ffi::c_char) -> i32;
        }
        let value = std::ffi::CString::new(value.unwrap_or("")).unwrap();
        assert_eq!(unsafe { _putenv_s(c"KICK_FIXTURE_MEMORY_SLOW_MS".as_ptr(), value.as_ptr()) }, 0);
    }
    #[cfg(not(windows))]
    match value {
        Some(v) => std::env::set_var("KICK_FIXTURE_MEMORY_SLOW_MS", v),
        None => std::env::remove_var("KICK_FIXTURE_MEMORY_SLOW_MS"),
    }
}

#[test]
fn taken_load_stays_outside_load_window() {
    let Some(plugin) = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|p| !p.is_empty()) else {
        return;
    };
    let folder = Folder::new();
    let saved = folder.child("saved");
    let saved_text = saved.to_string_lossy().into_owned();
    let mut s = Session::new(48000.0, 64).unwrap();
    s.add("memory", &plugin, "org.kick.test.memory").unwrap();
    s.commit().unwrap();
    s.save_performance(&saved_text).unwrap();
    s.load_performance(&saved_text, false).unwrap();
    std::fs::remove_dir_all(&saved).unwrap();
    s.save_performance(&saved_text).unwrap();

    // The C++ take-over case renders 4000 silent blocks before asking for the slow state (local_socket.cpp:1306-1307).
    let mut audio = s.take_audio().unwrap();
    let (mut left, mut right) = (vec![0f32; 64], vec![0f32; 64]);
    for _ in 0..4000 {
        s.service().unwrap();
        let _ = audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64);
        s.service().unwrap();
    }

    struct ClearSlow;
    impl Drop for ClearSlow {
        fn drop(&mut self) {
            set_slow(None);
        }
    }
    let _clear = ClearSlow;
    set_slow(Some("400"));
    let mut server = LocalServer::new();
    let (mut loader, mut watcher) = (connected_client(&mut server), connected_client(&mut server));
    let params = format!(r#"{{"directory":{}}}"#, json::quote(&saved_text));
    let load_id = loader.send("performance.load", &params, Duration::from_secs(30)).unwrap();
    let load_done = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        let loading_done = load_done.clone();
        let loading = scope.spawn(move || {
            let began = Instant::now();
            let reply = loader.wait(load_id, Duration::from_secs(30)).unwrap();
            loading_done.store(true, Ordering::Release);
            (reply, began.elapsed())
        });
        let watching_done = load_done.clone();
        let watching = scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let mut replies = Vec::new();
            for method in ["parts.meters", "session.status"] {
                let reply = watcher.call(method, "{}", SECOND).unwrap();
                replies.push((reply, !watching_done.load(Ordering::Acquire)));
            }
            replies
        });
        while !loading.is_finished() || !watching.is_finished() {
            server.poll(&mut s, 0);
            std::thread::yield_now();
        }
        let replies = watching.join().unwrap();
        let (loaded, elapsed) = loading.join().unwrap();
        assert!(loaded.contains(r#""loaded":true"#), "{loaded}");
        assert!(elapsed >= Duration::from_millis(100), "the fixture did not take the slow path: {elapsed:?}");
        for (reply, during) in replies {
            assert!(during, "the watcher ran after the load: {reply}");
            assert!(reply.contains("-32009"), "taken-over restore opened a load window: {reply}");
        }
    });
}
