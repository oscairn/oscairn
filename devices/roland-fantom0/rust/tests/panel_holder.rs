// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The panel holder's Rust port (panel_reader.cpp's holdPanel) against the C++: the same seam device, second-holder
// refusal, two readers, a broadcast, detach and stop through both, every event field, log line and count compared.
// The C++'s answers are recorded (tests/recorded/panel_holder.txt); the device is a test seam (a nonblocking
// socket of messages and a doorbell), never a real panel.
//
// Its own test binary: holdPanel installs process-wide signal handlers, so it must not share a
// process with the reader tests' threads.

use oscairn_fantom_link::{Action, InputKind, Kind, PanelDevice, PanelEvent, PanelMap, PanelReader, StreamStats};
use std::io::{Read, Write};
use std::os::unix::io::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/panel_holder.txt"));

fn map_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../panels/fantom-07.json")
}

fn shipped_map() -> PanelMap {
    let text = std::fs::read_to_string(map_path()).expect("reads the shipped map");
    PanelMap::parse(&text).expect("parses the shipped map")
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn kind_int(k: Kind) -> i32 {
    match k {
        Kind::Unknown => 0,
        Kind::Encoder => 1,
        Kind::Analog => 2,
        Kind::SwitchOn => 3,
        Kind::SwitchOff => 4,
    }
}

fn input_int(k: InputKind) -> i32 {
    match k {
        InputKind::Absolute => 0,
        InputKind::Relative => 1,
        InputKind::Switch => 2,
    }
}

fn action_int(a: Action) -> i32 {
    match a {
        Action::Move => 0,
        Action::Confirm => 1,
        Action::Cancel => 2,
        Action::Step => 3,
        Action::Apps => 4,
        Action::Number => 5,
        Action::Bank => 6,
        Action::Library => 7,
    }
}

fn event_line(e: &PanelEvent) -> String {
    let (flag, action, pane, steps) = match &e.navigation {
        Some(n) => (1, action_int(n.action), n.pane, n.steps),
        None => (0, 0, 0, 0),
    };
    format!(
        "event {:02x}{:02x}{:02x}{:02x} {} {} {} {} {:016x} {} {} {} {} {} {}\n",
        e.raw[0],
        e.raw[1],
        e.raw[2],
        e.raw[3],
        kind_int(e.kind),
        e.id,
        e.value,
        input_int(e.input.kind),
        e.input.value.to_bits(),
        i32::from(e.chatter),
        flag,
        action,
        pane,
        steps,
        hex(e.control.as_bytes())
    )
}

fn prefixed(tag: &str, events: &[PanelEvent], logs: &[String], stats: StreamStats) -> String {
    let mut out = String::new();
    for e in events {
        out.push_str(&format!("{tag} {}", event_line(e)));
    }
    for line in logs {
        out.push_str(&format!("{tag} log {line}\n"));
    }
    out.push_str(&format!("{tag} counts {} {} {}\n", stats.messages, stats.skipped, stats.unknown));
    out
}

fn analog(id: i32, value: i32) -> [u8; 4] {
    [0x80 | 4, (id & 0x7F) as u8, (((value >> 7) << 2) | (id >> 7)) as u8, (value & 0x7F) as u8]
}

fn count_log(logs: &[String], needle: &str) -> usize {
    logs.iter().filter(|l| l.contains(needle)).count()
}

fn wait_log(logs: &Arc<Mutex<Vec<String>>>, pred: impl Fn(&[String]) -> bool) -> bool {
    for _ in 0..5000 {
        {
            let guard = logs.lock().unwrap();
            if pred(&guard) {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

fn wait_events(events: &Arc<Mutex<Vec<PanelEvent>>>, n: usize) -> bool {
    for _ in 0..5000 {
        if events.lock().unwrap().len() >= n {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

fn compare(rust: &str, cpp: &str) {
    if rust == cpp {
        return;
    }
    let rust_lines: Vec<&str> = rust.lines().collect();
    let cpp_lines: Vec<&str> = cpp.lines().collect();
    for (i, (r, c)) in rust_lines.iter().zip(cpp_lines.iter()).enumerate() {
        if r != c {
            panic!("holder: line {} differs\nrust: {r}\ncpp:  {c}", i + 1);
        }
    }
    panic!(
        "holder: outputs differ in length: rust {} lines, cpp {} lines\nrust tail: {:?}\ncpp tail: {:?}",
        rust_lines.len(),
        cpp_lines.len(),
        rust_lines.last(),
        cpp_lines.last()
    );
}

#[test]
fn the_panel_holder_holds_the_same_device_as_the_cpp() {
    let folder = recorded::folder("panel-holder");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir(&folder).expect("makes the test's folder");
    let (socket_path, device_path) = (folder.join("holder.sock"), folder.join("device"));
    let socket_text = socket_path.to_str().expect("UTF-8 socket path").to_string();
    let device_text = device_path.to_str().expect("UTF-8 device path").to_string();
    std::fs::write(&device_path, b"").expect("writes the stand-in device file");

    // Opened O_RDWR | O_NOCTTY | O_CLOEXEC, whose number is the system's.
    let flags = [(format!("read-write {}", if cfg!(target_os = "macos") { 0x102_0002 } else { 0o2_000_402 }), "read-write FLAGS")];
    let cpp = recorded::unmarked(&CPP.text("holder"), &flags);

    let _ = std::fs::remove_file(&socket_path);
    let holder_logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let (data_read, mut data_write) = UnixStream::pair().expect("the data pair");
    data_read.set_nonblocking(true).expect("a nonblocking device, as the driver's read is");
    let data_read = Arc::new(data_read);
    let (bell_read, mut bell_write) = UnixStream::pair().expect("the bell pair");

    let open = {
        let logs = Arc::clone(&holder_logs);
        let data = Arc::clone(&data_read);
        Box::new(move |_: &str, flags: i32| {
            logs.lock().unwrap().push(format!("seam: open {} {flags}", if flags & 3 == 2 { "read-write" } else { "other" }));
            data.try_clone().map(|s| s.into_raw_fd()).map_err(|e| e.raw_os_error().unwrap_or(5))
        })
    };
    let wait = {
        let mut bell = bell_read;
        Box::new(move |_: i32| loop {
            let mut c = [0u8; 1];
            match bell.read(&mut c) {
                Ok(1) if c[0] == b's' => return Err(5), // EIO: the driver's wait failed
                Ok(1) => return Ok(0),
                Ok(_) => return Err(5),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.raw_os_error().unwrap_or(5)),
            }
        })
    };
    let logs = Arc::clone(&holder_logs);
    let socket_for_thread = socket_text.clone();
    let device_for_thread = device_text.clone();
    let holder = std::thread::spawn(move || {
        oscairn_fantom_link::hold_panel(
            &device_for_thread,
            &socket_for_thread,
            move |line| logs.lock().unwrap().push(line.to_string()),
            PanelDevice { open: Some(open), wait: Some(wait), patience: 200, take_over: false },
        )
    });
    assert!(wait_log(&holder_logs, |l| count_log(l, "holding ") == 1), "the holder holds the device");

    // A second holder on the same socket refuses before opening the device; its probe connection
    // reaches the first holder, which takes it in and reaps it as a reader gone.
    let second_open = {
        let logs = Arc::clone(&holder_logs);
        let data = Arc::clone(&data_read);
        Box::new(move |_: &str, _: i32| {
            logs.lock().unwrap().push("second: open".to_string());
            data.try_clone().map(|s| s.into_raw_fd()).map_err(|e| e.raw_os_error().unwrap_or(5))
        })
    };
    let second_logs = Arc::clone(&holder_logs);
    let second = oscairn_fantom_link::hold_panel(
        &device_text,
        &socket_text,
        move |line| second_logs.lock().unwrap().push(line.to_string()),
        PanelDevice { open: Some(second_open), wait: Some(Box::new(|_| Ok(0))), patience: 200, take_over: false },
    );
    assert_eq!(second, 1, "a second holder is refused");
    bell_write.write_all(b"!").expect("rings the bell for the probe");
    assert!(wait_log(&holder_logs, |l| count_log(l, "a reader detached (0 left)") == 1), "the holder reaps the probe");

    let map = shipped_map();
    let events1 = Arc::new(Mutex::new(Vec::<PanelEvent>::new()));
    let logs1 = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink_events = Arc::clone(&events1);
    let sink_logs = Arc::clone(&logs1);
    let r1 = PanelReader::from_socket(
        socket_text.clone(),
        map.clone(),
        move |e| sink_events.lock().unwrap().push(e),
        move |line| sink_logs.lock().unwrap().push(line.to_string()),
        None,
    );
    assert!(wait_log(&logs1, |l| count_log(l, "attached to the panel holder at ") == 1), "reader 1 attaches");
    bell_write.write_all(b"!").expect("rings the bell for reader 1");
    assert!(wait_log(&holder_logs, |l| count_log(l, "a reader attached (1 now)") == 2), "the holder takes reader 1 in");

    let events2 = Arc::new(Mutex::new(Vec::<PanelEvent>::new()));
    let logs2 = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink_events = Arc::clone(&events2);
    let sink_logs = Arc::clone(&logs2);
    let r2 = PanelReader::from_socket(
        socket_text.clone(),
        map,
        move |e| sink_events.lock().unwrap().push(e),
        move |line| sink_logs.lock().unwrap().push(line.to_string()),
        None,
    );
    assert!(wait_log(&logs2, |l| count_log(l, "attached to the panel holder at ") == 1), "reader 2 attaches");
    bell_write.write_all(b"!").expect("rings the bell for reader 2");
    assert!(wait_log(&holder_logs, |l| count_log(l, "a reader attached (2 now)") == 1), "the holder takes reader 2 in");

    let mut burst = Vec::new();
    burst.extend_from_slice(&analog(9, 500));
    burst.extend_from_slice(&analog(9, 501));
    data_write.write_all(&burst).expect("queues two messages");
    bell_write.write_all(b"!").expect("rings the bell for the burst");
    assert!(wait_events(&events1, 2) && wait_events(&events2, 2), "both readers hear the burst");
    let stats1 = r1.stats();
    let stats2 = r2.stats();

    drop(r1);
    bell_write.write_all(b"!").expect("rings the bell for reader 1's detach");
    assert!(wait_log(&holder_logs, |l| count_log(l, "a reader detached (1 left)") == 1), "the holder reaps reader 1");
    drop(r2);
    bell_write.write_all(b"!").expect("rings the bell for reader 2's detach");
    assert!(wait_log(&holder_logs, |l| count_log(l, "a reader detached (0 left)") == 2), "the holder reaps reader 2");

    bell_write.write_all(b"s").expect("rings the bell to end the wait");
    let holder_status = holder.join().expect("the holder thread ends");
    assert_eq!(holder_status, 1, "the holder reports the wait's error");
    assert!(wait_log(&holder_logs, |l| count_log(l, "released ") == 1), "the holder releases the device");
    drop(data_write);
    drop(bell_write);
    let _ = std::fs::remove_dir_all(&folder);

    let mut rust = String::new();
    rust.push_str(&prefixed("r1", &events1.lock().unwrap(), &logs1.lock().unwrap(), stats1));
    rust.push_str(&prefixed("r2", &events2.lock().unwrap(), &logs2.lock().unwrap(), stats2));
    rust.push_str(&format!("holder status {holder_status}\n"));
    for line in holder_logs.lock().unwrap().iter() {
        rust.push_str(&format!("holder log {line}\n"));
    }
    compare(&rust, &cpp);
    let events1 = events1.lock().unwrap();
    assert_eq!(events1.len(), 2, "reader 1 hears both messages");
    assert_eq!(events1.iter().map(|e| e.value).collect::<Vec<_>>(), vec![500, 501]);
    assert!(events1.iter().all(|e| e.control == "fader:1" && e.kind == Kind::Analog), "both messages decode as fader:1");
    assert_eq!(stats1.messages, 2);
    assert_eq!(stats2.messages, 2);
    let logs = holder_logs.lock().unwrap();
    assert_eq!(count_log(&logs, "another panel holder runs"), 1);
    assert_eq!(count_log(&logs, "second: open"), 0, "the refused holder never opens the device");
    assert_eq!(count_log(&logs, "released "), 1);
}

/// A reader that stops reading a while (#888) misses nothing: what its socket has no room for waits for it, in order. One that
/// never reads is let go once it is too far behind, and holds no other reader up.
#[test]
fn a_slow_reader_hears_every_message_and_one_that_never_reads_is_detached() {
    let folder = recorded::folder("panel-holder-slow");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir(&folder).expect("makes the test's folder");
    let (socket_path, device_path) = (folder.join("holder.sock"), folder.join("device"));
    std::fs::write(&device_path, b"").expect("writes the stand-in device file");
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let (data_read, mut data_write) = UnixStream::pair().expect("the data pair");
    data_read.set_nonblocking(true).expect("a nonblocking device, as the driver's read is");
    let (mut bell, mut bell_write) = UnixStream::pair().expect("the bell pair");
    let open = Box::new(move |_: &str, _: i32| data_read.try_clone().map(|s| s.into_raw_fd()).map_err(|e| e.raw_os_error().unwrap_or(5)));
    let wait = Box::new(move |_: i32| match bell.read(&mut [0]) {
        Ok(1) => Ok(0),
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Ok(0),
        _ => Err(5),
    });
    let holder = {
        let (logs, device, socket) = (Arc::clone(&logs), device_path.to_str().unwrap().to_string(), socket_path.to_str().unwrap().to_string());
        std::thread::spawn(move || {
            let device_seam = PanelDevice { open: Some(open), wait: Some(wait), patience: 200, take_over: false };
            oscairn_fantom_link::hold_panel(&device, &socket, move |line| logs.lock().unwrap().push(line.to_string()), device_seam)
        })
    };
    assert!(wait_log(&logs, |l| count_log(l, "holding ") == 1), "the holder holds the device");
    let attach = |bell: &mut UnixStream, number: usize| {
        let reader = UnixStream::connect(&socket_path).expect("a reader attaches");
        reader.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        bell.write_all(b"!").unwrap();
        assert!(wait_log(&logs, |l| count_log(l, &format!("a reader attached ({number} now)")) == 1), "the holder takes it in");
        reader
    };
    let (mut slow, mut stuck) = (attach(&mut bell_write, 1), attach(&mut bell_write, 2));

    let sent: Vec<u8> = (0..100_000).flat_map(|i| analog(9, i % 1000)).collect();
    let (first, second) = sent.split_at(40_000 * 4);
    let mut heard = vec![0; sent.len()];
    let (early, late) = heard.split_at_mut(first.len());
    let mut send = |bytes: &[u8]| {
        for part in bytes.chunks(4096) {
            data_write.write_all(part).expect("the panel sends");
            bell_write.write_all(b"!").expect("rings the bell");
        }
    };
    send(first);
    std::thread::sleep(Duration::from_millis(100)); // the slow one reads nothing meanwhile
    slow.read_exact(early).expect("everything sent while it stood still");
    std::thread::scope(|scope| {
        scope.spawn(|| slow.read_exact(late).expect("and everything after"));
        send(second);
    });
    assert!(heard == sent, "each message once, in order");
    assert!(wait_log(&logs, |l| count_log(l, "a reader detached, too far behind (1 left)") == 1), "the one that never reads is let go");
    let mut left = Vec::new();
    stuck.read_to_end(&mut left).expect("its connection ends");
    assert!(sent.starts_with(&left), "with nothing left out before the end");
    drop((data_write, bell_write)); // the wait fails: the holder ends
    assert_eq!(holder.join().unwrap(), 1);
    let _ = std::fs::remove_dir_all(&folder);
}
