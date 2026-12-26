// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_hostile.cpp on the Rust worker host: a plugin worker is untrusted. What it writes into its shared block, the file under
//! that block, its description and its control replies must not crash, corrupt or hold the engine. Each test runs the protocol-hostile
//! worker in one of its ways (OSCAIRN_TEST_WORKER_HOSTILE, engine/rust/src/worker/hostile.rs) and checks the engine contains it:
//! pools and truncate (the block's places and its file), channels and parameters (a description refused at load), flood, trickle,
//! drip and deaf (a request never answered ends within the reply timeout, 1 s here), asset, assetgrow, assetfifo and assetlink
//! (a worker's asset made only of a plain file in the temporary folder, of a bounded size, read once through the engine's descriptor),
//! second and nomemory (a load refused after the worker made the plugin), and fork and hang (what a plugin started ends with its
//! worker, and the worker with the engine).
#![cfg(unix)] // its hostile worker is built only with OSCAIRN_POSIX_HOST, and assetfifo makes a FIFO
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_clap_host::event::Event;
use oscairn_engine_core::{load_in_worker, placement_policy, worker_failures, ReplyBound, WorkerPlugin};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FRAMES: u32 = 64;
const ECHO: &str = "org.oscairn.test.sysex-echo"; // no audio ports; SysEx in and out

struct Rig {
    _home: Home,
    worker: String,
    fixture: String,
}
/// The way's worker and the SysEx echo, in a data folder of the test's own, the way set for the workers started after.
fn rig(way: &str) -> Option<Res<Rig>> {
    let [worker, fixture] = fixtures(["OSCAIRN_TEST_HOSTILE_WORKER", "OSCAIRN_TEST_SYSEX"])?;
    Some(Home::new(&format!("hostile-{way}")).map(|home| {
        fixture_env("OSCAIRN_TEST_WORKER_HOSTILE", Some(way));
        fixture_env("OSCAIRN_WORKER_REPLY_SECONDS", Some("1"));
        fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("50000"));
        place(&worker, 0);
        Rig { _home: home, worker, fixture }
    }))
}
impl Rig {
    fn load(&self) -> Result<WorkerPlugin, String> {
        load(&self.fixture, true)
    }
}
fn load(fixture: &str, offline: bool) -> Result<WorkerPlugin, String> {
    load_in_worker(&placement_policy(), fixture, ECHO, 48000.0, FRAMES, offline, 0, None).map_err(|f| f.message)
}
impl Drop for Rig {
    fn drop(&mut self) {
        for name in ["OSCAIRN_TEST_WORKER_HOSTILE", "OSCAIRN_WORKER_REPLY_SECONDS", "OSCAIRN_WORKER_BUDGET_US", "OSCAIRN_TEST_HOSTILE_ASSETS"] {
            fixture_env(name, None);
        }
        let _ = &self.worker;
    }
}

/// Blocks of one SysEx message each through the echo: every message comes back whole.
#[allow(unsafe_code)] // the host's process call: no audio buffers, one event
fn echoes(p: &WorkerPlugin, blocks: u32, what: &str) {
    for block in 0..blocks {
        let bytes: [u8; 4] = [0xF0, 0x7D, (block & 0x7F) as u8, 0xF7];
        let header = clap_sys::events::clap_event_header {
            size: size_of::<clap_sys::events::clap_event_midi_sysex>() as u32,
            time: 0,
            space_id: clap_sys::events::CLAP_CORE_EVENT_SPACE_ID,
            type_: clap_sys::events::CLAP_EVENT_MIDI_SYSEX,
            flags: 0,
        };
        let sysex = clap_sys::events::clap_event_midi_sysex { header, port_index: 0, buffer: bytes.as_ptr(), size: bytes.len() as u32 };
        let event = Event::from(&sysex);
        // SAFETY: the one audio thread this test is; no buffers; the event outlives the call.
        let done = unsafe { p.process(std::ptr::null(), 0, std::ptr::null(), 0, FRAMES, &event, 1, std::ptr::null()) };
        assert!(done, "{what}: block {block}");
        let back = p.output_events().iter().any(|e| {
            let h = e.header();
            if h.space_id != clap_sys::events::CLAP_CORE_EVENT_SPACE_ID || h.type_ != clap_sys::events::CLAP_EVENT_MIDI_SYSEX {
                return false;
            }
            let y: clap_sys::events::clap_event_midi_sysex = e.get();
            // SAFETY: the host's output list holds the event's bytes until the next block.
            y.size as usize == bytes.len() && unsafe { std::slice::from_raw_parts(y.buffer, y.size as usize) } == bytes
        });
        assert!(back, "{what}: block {block}'s message echoed");
    }
}

/// The block's places and its file are the engine's own: the worker's writes over the pools' offsets, and its cut of the file, leave
/// the engine running and the plugin echoing.
fn survives(way: &str) -> Res {
    let Some(rig) = rig(way) else { return Ok(()) };
    let rig = rig?; // held to the end: a restarted worker inherits the way too
    let p = rig.load()?;
    echoes(&p, 20, way);
    assert!(p.failure().is_empty(), "{way}: the worker kept running: {}", p.failure());
    Ok(())
}
/// A description the block cannot be made for is refused at load.
fn refused(way: &str) -> Res {
    let Some(rig) = rig(way) else { return Ok(()) };
    let why = rig?.load().err().unwrap_or_default();
    assert!(why.contains("too many"), "{way}: the load refused: {why}");
    Ok(())
}
/// A request the worker never finishes answering ends within the reply timeout (1 s here), the worker failed and restarted; drip's
/// under a ReplyBound (an open's), whose wait for each of the worker's requests must not start the clock again.
fn bounded(way: &str) -> Res {
    let Some(rig) = rig(way) else { return Ok(()) };
    let rig = rig?; // held to the end: a restarted worker inherits the way too
    let p = rig.load()?;
    let (pid_before, failures_before) = (p.worker_pid(), worker_failures());
    let began = Instant::now();
    let threw = {
        let _bound = ReplyBound::new(Duration::from_millis(if way == "drip" { 500 } else { 0 }));
        p.try_parameter_text(0, 0.0).err().map(|f| f.message).unwrap_or_default()
    };
    let seconds = began.elapsed().as_secs_f64();
    // The supervisor restarts a failed worker on its own thread and clears failure() once it is back: wait for the restart.
    for _ in 0..500 {
        if p.statistics().restarts != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (failure, restarts, failures_after, pid_after) = (p.failure(), p.statistics().restarts, worker_failures(), p.worker_pid());
    let detail = format!("threw={threw:?} failure={failure:?} restarts={restarts} workerFailures={failures_before}->{failures_after} pid={pid_before}->{pid_after} elapsed={seconds}s");
    assert!(seconds < 10.0, "{way}: the request ended after {seconds} s ({detail})");
    assert!(threw.contains("stopped answering"), "{way}: the request failed as a lost worker ({detail})");
    assert!(failures_after > failures_before, "{way}: the worker failure was counted ({detail})");
    assert!(restarts >= 1, "{way}: the worker restarted ({detail})");
    Ok(())
}

/// The temporary folder's own, removed when it goes (and the file outside it, where there is one).
struct Gone(PathBuf, PathBuf);
impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        let _ = std::fs::remove_file(&self.1);
    }
}
fn stamp() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}
/// The worker's `files` (OSCAIRN_TEST_HOSTILE_ASSETS), asked of with a parameter text through the data folder's own store.
fn asked(rig: &Rig, files: &str) -> Result<(WorkerPlugin, String, f64), String> {
    fixture_env("OSCAIRN_TEST_HOSTILE_ASSETS", Some(files));
    oscairn_engine_core::set_answer(oscairn_control::asset_store::answer);
    let p = rig.load()?;
    p.set_assets(Some(oscairn_control::asset_store::TABLE.0));
    let began = Instant::now();
    let text = match p.try_parameter_text(0, 0.0) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(f) => f.message,
    };
    Ok((p, text, began.elapsed().as_secs_f64()))
}
fn copies(folder: &Path, each: &mut dyn FnMut(&Path)) {
    let Ok(list) = std::fs::read_dir(folder) else { return };
    for entry in list.flatten() {
        let path = entry.path();
        if path.is_dir() {
            copies(&path, each);
        } else if entry.metadata().is_ok_and(|m| m.is_file()) {
            each(&path);
        }
    }
}

/// A worker's asset is made only of a file in the temporary folder and of a bounded size: a file elsewhere and a huge (sparse) one
/// are refused at once, nothing copied, and a small one is made.
#[test]
fn asset() -> Res {
    let Some(rig) = rig("asset") else { return Ok(()) };
    let rig = rig?;
    let temp = std::env::temp_dir().join(format!("oscairn-hostile-asset-{}", stamp()));
    let _gone = Gone(temp.clone(), temp.join("none"));
    std::fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    let (huge, small) = (temp.join("huge.wav"), temp.join("small.wav"));
    std::fs::File::create(&huge).and_then(|f| f.set_len(1 << 40)).map_err(|e| e.to_string())?; // 1 TiB, sparse: no disk used
    std::fs::write(&small, "made").map_err(|e| e.to_string())?;
    let elsewhere = std::fs::canonicalize(&rig.worker).map_err(|e| e.to_string())?; // the build folder
    let outside = !elsewhere.starts_with(std::fs::canonicalize(std::env::temp_dir()).map_err(|e| e.to_string())?);
    let files = format!("{}\n{}\n{}", elsewhere.display(), huge.display(), small.display());
    let (p, text, seconds) = asked(&rig, &files)?;
    assert!(seconds < 10.0, "asset: the requests ended after {seconds} s");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "asset: three answers: {text}");
    if outside {
        assert!(lines[0].contains("temporary folder"), "asset: a file outside refused: {}", lines[0]);
    }
    assert!(lines[1].contains("too large"), "asset: the huge file refused: {}", lines[1]);
    assert_eq!(lines[2], "made", "asset: the small file made");
    let mut huge_copies = 0;
    copies(&rig._home.0, &mut |f| huge_copies += usize::from(f.file_name().is_some_and(|n| n == "huge.wav")));
    assert_eq!(huge_copies, 0, "asset: no copy of the huge file");
    assert!(p.failure().is_empty(), "asset: the worker kept running: {}", p.failure());
    Ok(())
}

/// A worker's file read once through the engine's own descriptor: grown after the check it is refused at once, not read to its new
/// end; a FIFO swapped in does not hold the engine; a link swapped in is never followed, so a file outside the temporary folder is
/// never copied.
#[allow(unsafe_code)] // libc's mkfifo
fn raced(way: &str) -> Res {
    let Some(rig) = rig(way) else { return Ok(()) };
    let rig = rig?;
    let stamp = stamp();
    let temp = std::env::temp_dir().join(format!("oscairn-hostile-{way}-{stamp}"));
    let secret = std::env::current_dir().map_err(|e| e.to_string())?.join(format!("oscairn-hostile-secret-{stamp}")); // outside the temporary folder
    let _gone = Gone(temp.clone(), secret.clone());
    std::fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    fixture_env("OSCAIRN_PLUGIN_WRITES", temp.to_str()); // the worker swaps and grows them
    let (name, plain, fifo) = (temp.join("made.wav"), temp.join("plain.wav"), temp.join("fifo.wav"));
    let files = if way == "assetgrow" {
        std::fs::File::create(&name).and_then(|f| f.set_len(128 << 20)).map_err(|e| e.to_string())?;
        name.display().to_string()
    } else {
        std::fs::write(&plain, "made").map_err(|e| e.to_string())?;
        std::fs::write(&secret, format!("secret {stamp}")).map_err(|e| e.to_string())?;
        if way == "assetfifo" {
            let c = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
            extern "C" {
                fn mkfifo(path: *const std::ffi::c_char, mode: u32) -> i32;
            }
            // SAFETY: a NUL-terminated path of ours.
            assert_eq!(unsafe { mkfifo(c.as_ptr(), 0o600) }, 0, "{way}: the FIFO made");
        }
        format!("{}\n{}\n{}", name.display(), plain.display(), if way == "assetfifo" { &fifo } else { &secret }.display())
    };
    let (p, text, seconds) = asked(&rig, &files)?;
    assert!(seconds < 10.0, "{way}: the requests ended after {seconds} s: {text}");
    if way == "assetgrow" {
        assert!(text.contains("changed") || text.contains("in use") || text.contains("still open"), "{way}: the grown file refused: {text}");
    } else {
        assert!(text.starts_with("made "), "{way}: the worker's count: {text}");
    }
    let secret_text = std::fs::read(&secret).unwrap_or_default();
    copies(&rig._home.0, &mut |f| {
        assert!(f.metadata().map_or(0, |m| m.len()) <= 128 << 20, "{way}: no copy past the file's size: {}", f.display());
        assert!(secret_text.is_empty() || std::fs::read(f).unwrap_or_default() != secret_text, "{way}: the file outside never copied: {}", f.display());
    });
    assert!(p.failure().is_empty(), "{way}: the worker kept running: {}", p.failure());
    Ok(())
}

/// A plugin refused after its shared host described it is let go there, and the host stays in step: the plugin it has plays on
/// in the same worker, and there is room for as many more refused ones as it is asked for.
#[test]
fn second() -> Res {
    let Some(rig) = rig("second") else { return Ok(()) };
    let rig = rig?;
    place(&rig.worker, 1);
    let p = load(&rig.fixture, false)?; // offline would be a worker of its own
    let (pid, failures) = (p.worker_pid(), worker_failures());
    for i in 0..260 {
        let why = load(&rig.fixture, false).err().unwrap_or_default();
        assert!(why.contains("too many audio channels"), "load {i} refused for its channels: {why}"); // not "Too many plugins", past the 256 a worker holds
    }
    p.try_parameter_text(0, 0.0).map_err(|f| f.message)?;
    assert!(p.failure().is_empty() && p.worker_pid() == pid && worker_failures() == failures, "the host was not lost: {}", p.failure());
    echoes(&p, 20, "second");
    Ok(())
}
/// A load refused once its node is attached (its memory not told) says so, and does not wait for a lock it holds itself.
#[test]
fn nomemory() -> Res {
    let Some(rig) = rig("nomemory") else { return Ok(()) };
    let rig = rig?;
    let (told, answer) = std::sync::mpsc::channel();
    let fixture = rig.fixture.clone();
    std::thread::spawn(move || told.send(load(&fixture, true).err().unwrap_or_default()));
    let why = answer.recv_timeout(Duration::from_secs(10)).map_err(|_| "the load never came back")?;
    assert!(why.contains("No memory declaration"), "{why}");
    Ok(())
}

/// Whether the process runs: one that ended and that nobody asks after (a container's first process) does not.
fn runs(pid: &str) -> bool {
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().expect("runs ps");
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}
fn ends(pid: &str) -> bool {
    (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        !runs(pid)
    })
}
/// The process a plugin started (fork's text is its pid) ends when its worker is killed, and when its worker is let go.
#[test]
fn fork() -> Res {
    let Some(rig) = rig("fork") else { return Ok(()) };
    let rig = rig?;
    let p = rig.load()?;
    let started = || p.try_parameter_text(0, 0.0).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|f| f.message);
    let first = started()?;
    assert!(runs(&first), "the plugin started a process: {first}");
    oscairn_engine_core::kill_worker(p.worker_pid());
    assert!(ends(&first), "it ends with its killed worker");
    for _ in 0..500 {
        if p.statistics().restarts != 0 && p.failure().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let second = started()?;
    assert!(runs(&second), "the restarted plugin started another: {second}");
    drop(p);
    assert!(ends(&second), "it ends with its worker let go");
    Ok(())
}
/// The engine the_worker_ends_with_a_killed_engine kills, a process of its own: OSCAIRN_TEST_ENGINE_WAY's worker, its pid told, then a
/// parameter's text asked.
#[test]
#[ignore = "the_worker_ends_with_a_killed_engine runs it"]
fn engine_to_kill() -> Res {
    let Ok(way) = std::env::var("OSCAIRN_TEST_ENGINE_WAY") else { return Ok(()) };
    let Some(rig) = rig(&way) else { return Ok(()) };
    let rig = rig?;
    fixture_env("OSCAIRN_WORKER_REPLY_SECONDS", Some("60")); // hang: the engine still waits when it is killed
    let p = rig.load()?;
    println!("pid={};", p.worker_pid());
    println!("pid={};", p.try_parameter_text(0, 0.0).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default());
    std::thread::sleep(Duration::from_secs(60));
    Ok(())
}
/// An engine that dies leaves no worker behind, nor what its plugin started: one that answers, and one stuck in its plugin.
#[test]
fn the_worker_ends_with_a_killed_engine() -> Res {
    use std::io::BufRead;
    if fixtures(["OSCAIRN_TEST_HOSTILE_WORKER", "OSCAIRN_TEST_SYSEX"]).is_none() {
        return Ok(());
    }
    for (way, told) in [("fork", 2), ("hang", 1)] {
        let mut engine = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .args(["engine_to_kill", "--exact", "--ignored", "--nocapture"])
            .env("OSCAIRN_TEST_ENGINE_WAY", way)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let lines = std::io::BufReader::new(engine.stdout.take().ok_or("no output")?).lines().map_while(Result::ok);
        let pids: Vec<String> = lines.filter_map(|l| Some(l.split_once("pid=")?.1.trim_end_matches(';').to_owned())).take(told).collect();
        std::thread::sleep(Duration::from_millis(500)); // the text asked, and the worker stuck in it
        let ran = pids.iter().all(|p| runs(p));
        engine.kill().and_then(|()| engine.wait()).map_err(|e| e.to_string())?;
        assert!(ran && pids.len() == told, "{way}: the worker ran: {pids:?}");
        for pid in &pids {
            assert!(ends(pid), "{way}: {pid} of {pids:?} still runs");
        }
    }
    Ok(())
}

#[test]
fn pools() -> Res {
    survives("pools")
}
#[test]
fn truncate() -> Res {
    survives("truncate")
}
#[test]
fn channels() -> Res {
    refused("channels")
}
#[test]
fn parameters() -> Res {
    refused("parameters")
}
#[test]
fn flood() -> Res {
    bounded("flood")
}
#[test]
fn trickle() -> Res {
    bounded("trickle")
}
#[test]
fn drip() -> Res {
    bounded("drip")
}
#[test]
fn deaf() -> Res {
    bounded("deaf")
}
#[test]
fn assetgrow() -> Res {
    raced("assetgrow")
}
#[test]
fn assetfifo() -> Res {
    raced("assetfifo")
}
#[test]
fn assetlink() -> Res {
    raced("assetlink")
}
