// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_unprivileged.cpp on the Rust worker host: a root engine's plugins do not run as root (#648; the devices' engine is root): each
//! worker and the scan helper become a user of their own with no privileges, and still load, save and restore state in folders only root
//! can open, make assets and come back after a crash. Needs root: skipped (a line says so) otherwise. Linux only. CI runs it again under
//! sudo (control-rust-unprivileged). Not run on the machine it was written on (no root, not Linux): the first run is CI's.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
mod common;
use common::*;
use oscairn_engine_core::{load_in_worker, placement_policy, set_answer};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const SCHED_FIFO: i32 = 1;
const RLIMIT_RTPRIO: i32 = 14;
#[repr(C)]
struct SchedParam {
    priority: i32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Limit {
    current: u64,
    maximum: u64,
}
extern "C" {
    fn geteuid() -> u32;
    fn setgroups(size: usize, list: *const u32) -> i32;
    fn getrlimit(resource: i32, limit: *mut Limit) -> i32;
    fn setrlimit(resource: i32, limit: *const Limit) -> i32;
    fn pthread_self() -> usize;
    fn pthread_setschedparam(thread: usize, policy: i32, param: *const SchedParam) -> i32;
    fn sched_getscheduler(pid: i32) -> i32;
}

fn read(path: &Path) -> String {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}
/// A line of /proc/PID/status, its fields joined by single spaces.
fn status(pid: i64, key: &str) -> String {
    for line in read(Path::new(&format!("/proc/{pid}/status"))).lines() {
        if let Some(rest) = line.strip_prefix(&format!("{key}:")) {
            return rest.split_whitespace().collect::<Vec<_>>().join(" ");
        }
    }
    "none".into()
}
/// One user and group in every slot, not root's, no other group, no capability, none to gain. The user.
fn unprivileged(pid: i64, who: &str) -> u64 {
    let user: u64 = status(pid, "Uid").split(' ').next().and_then(|u| u.parse().ok()).unwrap_or(0);
    let four = format!("{user} {user} {user} {user}");
    assert!(user > 0, "{who} runs as a user of its own: {}", status(pid, "Uid"));
    assert!(status(pid, "Uid") == four && status(pid, "Gid") == four, "{who}'s users {}, groups {}", status(pid, "Uid"), status(pid, "Gid"));
    assert!(status(pid, "Groups").is_empty(), "{who} in no other group: {}", status(pid, "Groups"));
    for set in ["CapInh", "CapPrm", "CapEff", "CapAmb"] {
        assert_eq!(u64::from_str_radix(&status(pid, set), 16).unwrap_or(u64::MAX), 0, "{who}'s {set}: {}", status(pid, set));
    }
    assert_eq!(status(pid, "NoNewPrivs"), "1", "{who} can gain no privileges");
    user
}
fn eventually(f: impl Fn() -> bool) -> bool {
    (0..1000).any(|_| f() || {
        std::thread::sleep(Duration::from_millis(10));
        false
    })
}
struct Gone(std::path::PathBuf);
impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[allow(unsafe_code)] // geteuid, setgroups, the real-time probe and sched_getscheduler: std has none
fn a_root_engines_plugins_run_unprivileged() -> Res {
    let Some([worker, hostile, scan, fixture, sysex, hanging]) = fixtures([
        "OSCAIRN_VERSIONS_WORKER",
        "OSCAIRN_TEST_HOSTILE_WORKER",
        "OSCAIRN_TEST_SCAN",
        "OSCAIRN_TEST_FIXTURE_V1",
        "OSCAIRN_TEST_SYSEX",
        "OSCAIRN_TEST_SCAN_HANG",
    ]) else {
        return Ok(());
    };
    // SAFETY: plain system calls.
    if unsafe { geteuid() } != 0 {
        eprintln!("skipped: needs root");
        return Ok(());
    }
    let _home = Home::new("unprivileged")?;
    let root_group = 0u32;
    // SAFETY: one readable group id.
    assert_eq!(unsafe { setgroups(1, &root_group) }, 0, "in root's group too, as a login leaves it");
    let top = std::env::temp_dir().join(format!("oscairn-unprivileged-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let _gone = Gone(top.clone());
    let io = |e: std::io::Error| e.to_string();
    // The data folder as a device's root has it, behind a folder only root may enter; the plugin installed in it.
    let (home, bundles) = (top.join("root/oscairn"), top.join("root/oscairn/Plugins/clap"));
    std::fs::create_dir_all(&bundles).map_err(io)?;
    std::fs::create_dir_all(home.join("Performances")).map_err(io)?;
    let mode = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).map_err(io);
    mode(&top, 0o755)?;
    mode(&top.join("root"), 0o700)?;
    mode(&home.join("Performances"), 0o755)?;
    let installed = |from: &str| -> Res<String> {
        let to = bundles.join(Path::new(from).file_name().ok_or("a file name")?);
        std::fs::copy(from, &to).map_err(io)?;
        mode(&to, 0o755)?;
        Ok(to.to_string_lossy().into_owned())
    };
    let (fixture, sysex, hanging) = (installed(&fixture)?, installed(&sysex)?, installed(&hanging)?);
    fixture_env("OSCAIRN_DATA_HOME", Some(&home.to_string_lossy()));
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("50000"));
    place(&worker, 0);

    // The audio thread's priority outlives root's: where this process may have it, the worker must.
    let realtime = std::thread::spawn(|| {
        let wanted = SchedParam { priority: 70 };
        // SAFETY: this thread's own handle and a readable parameter.
        let thread_ok = unsafe { pthread_setschedparam(pthread_self(), SCHED_FIFO, &wanted) } == 0;
        let (mut was, most) = (Limit { current: 0, maximum: 0 }, Limit { current: 70, maximum: 70 });
        // SAFETY: a writable limit, and readable ones.
        unsafe {
            getrlimit(RLIMIT_RTPRIO, &mut was);
            let ok = thread_ok && (was.maximum >= 70 || setrlimit(RLIMIT_RTPRIO, &most) == 0);
            if ok {
                setrlimit(RLIMIT_RTPRIO, &was);
            }
            ok
        }
    })
    .join()
    .map_err(|_| "the probe thread")?;

    set_answer(oscairn_control::asset_store::answer);
    let p = load_in_worker(&placement_policy(), &fixture, "org.kick.test.effect", 48000.0, 64, false, 0, None).map_err(|f| f.message)?;
    let pid = p.worker_pid();
    let user = unprivileged(pid, "a worker");
    let fifo = std::fs::read_dir(format!("/proc/{pid}/task"))
        .map_err(io)?
        .flatten()
        // SAFETY: a thread id of the worker, read only.
        .any(|t| unsafe { sched_getscheduler(t.file_name().to_string_lossy().parse().unwrap_or(0)) } == SCHED_FIFO);
    if realtime {
        assert!(fifo, "the worker's audio thread is real-time");
    } else {
        eprintln!("not checked: this container may not make threads real-time");
    }
    assert_eq!(std::fs::metadata(home.join("Performances")).map_err(io)?.mode() & 0o777, 0o700, "the Performances closed to plugins");

    // Its folder, which root's engine empties and reads the recovery records from, cannot be replaced by a link to another's.
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).map_err(io)?;
    let own = std::path::PathBuf::from(String::from_utf8_lossy(line.split(|b| *b == 0).nth(5).ok_or("its folder")?).into_owned());
    let own_is = |f: &Path| std::fs::symlink_metadata(f).map(|m| (m.is_dir(), u64::from(m.uid()), m.mode() & 0o777)).map_err(io);
    assert_eq!(own_is(&own)?, (true, user, 0o700), "the folder is the worker's alone");
    let away = Command::new("mv").arg(&own).arg(own.with_extension("away")).uid(user as u32).gid(user as u32).stderr(Stdio::null()).status().map_err(io)?;
    assert!(!away.success() && own_is(&own)?.0, "the worker's user cannot move its folder away");

    // State through folders the worker cannot open, the saved files root's, then back into the same worker.
    assert!(p.set_parameter(7, 0.25), "a parameter set");
    let saved = home.join("Performances/one/nodes/1");
    p.save_snapshot(&saved.to_string_lossy()).map_err(|f| f.message)?;
    let mut left = vec![home.join("Performances")];
    while let Some(folder) = left.pop() {
        for entry in std::fs::read_dir(&folder).map_err(io)?.flatten() {
            assert_eq!(entry.metadata().map_err(io)?.uid(), 0, "root owns {}", entry.path().display());
            if entry.path().is_dir() {
                left.push(entry.path());
            }
        }
    }
    assert!(!read(&saved.join("snapshot")).is_empty(), "the snapshot saved");
    p.set_parameter(7, 0.75);
    p.load_snapshot(&saved.to_string_lossy()).map_err(|f| f.message)?;
    assert_eq!(p.parameter_value(7), 0.25, "the snapshot's value back");
    let state = home.join("Performances/state").to_string_lossy().into_owned();
    p.save_state(&state).map_err(|f| f.message)?;
    p.set_parameter(7, 0.75);
    p.load_state(&state).map_err(|f| f.message)?;
    assert_eq!(p.parameter_value(7), 0.25, "the state's value back");

    // A crash: the new worker the same user, the record restored.
    Command::new("kill").args(["-KILL", &pid.to_string()]).status().map_err(io)?;
    assert!(eventually(|| p.statistics().restarts > 0 && p.failure().is_empty()), "the worker restarted: {}", p.failure());
    assert!(p.worker_pid() != pid && unprivileged(p.worker_pid(), "a restarted worker") == user, "the same user after a restart");
    assert_eq!(p.parameter_value(7), 0.25, "the value restored");

    // Assets: of a file the worker's user owns, not of root's nor another worker's, a hard link included.
    let (mine, roots, others, linked) = (top.join("mine.wav"), top.join("roots.wav"), top.join("others.wav"), top.join("linked.wav"));
    for f in [&mine, &roots, &others] {
        std::fs::write(f, "made").map_err(io)?;
    }
    std::fs::hard_link(&roots, &linked).map_err(io)?;
    fixture_env("OSCAIRN_TEST_WORKER_HOSTILE", Some("asset"));
    fixture_env("OSCAIRN_TEST_HOSTILE_ASSETS", Some(&format!("{}\n{}\n{}\n{}", mine.display(), roots.display(), others.display(), linked.display())));
    place(&hostile, 0);
    let h = load_in_worker(&placement_policy(), &sysex, "org.oscairn.test.sysex-echo", 48000.0, 64, true, 0, None).map_err(|f| f.message)?;
    h.set_assets(Some(oscairn_control::asset_store::TABLE.0));
    let second = unprivileged(h.worker_pid(), "a second worker");
    assert_ne!(second, user, "each worker its own user");
    std::os::unix::fs::chown(&mine, Some(second as u32), Some(second as u32)).map_err(io)?;
    std::os::unix::fs::chown(&others, Some(user as u32), Some(user as u32)).map_err(io)?;
    let text = h.try_parameter_text(0, 0.0).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|f| f.message)?;
    let mut answers = text.lines();
    assert_eq!(answers.next(), Some("made"), "its own file made an asset: {text}");
    for whose in ["root's", "another worker's", "a link of root's"] {
        let line = answers.next().unwrap_or("");
        assert!(line.contains("only of its own files"), "{whose} refused: {line}");
    }
    fixture_env("OSCAIRN_TEST_WORKER_HOSTILE", None);
    fixture_env("OSCAIRN_TEST_HOSTILE_ASSETS", None);

    // The scan helper, caught inside a plugin that hangs as it is scanned.
    let mut child = Command::new(&scan).args(["--worker", &hanging]).stdin(Stdio::piped()).process_group(0).spawn().map_err(io)?;
    let hanging_name = Path::new(&hanging).file_name().unwrap().to_string_lossy().into_owned();
    let pid = i64::from(child.id());
    assert!(eventually(|| read(Path::new(&format!("/proc/{pid}/maps"))).contains(&hanging_name)), "the scan reached the plugin");
    let scanner = unprivileged(pid, "the scan helper");
    assert!(scanner != user && scanner != second, "the scan helper no worker's user");
    child.kill().map_err(io)?;
    child.wait().map_err(io)?;

    // Its extractor still reads a file in a folder only root can open.
    let sound = home.join("Performances/sound.wav");
    let head = b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x08\0\0\0\0\0\0\0\0\0\0\0";
    std::fs::write(&sound, &head[..52]).map_err(io)?;
    let out = Command::new(&scan).args(["--extract", "audio"]).arg(&sound).stdin(Stdio::null()).output().map_err(io)?;
    assert!(out.status.success(), "the extractor ran");
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"rate\":48000"), "the file's fields: {}", String::from_utf8_lossy(&out.stdout));
    Ok(())
}
