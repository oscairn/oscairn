// SPDX-License-Identifier: AGPL-3.0-or-later
//! Plugin workers and the scan helper on Linux run in the sandbox whoever's the engine is (#648): the system-call filter is on, the
//! engine's environment stays with the engine, and state still crosses to and from a data folder the plugin cannot open. What the
//! sandbox itself refuses is core/clap-host/rust/src/isolated.rs's `sandboxed`. Not sanitized: that worker has no sandbox.
#![cfg(all(target_os = "linux", not(feature = "sanitized")))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
mod common;
use common::*;
use oscairn_engine_core::{load_in_worker, placement_policy};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

/// A number of /proc/PID/status; a container's own filter counts for every process in it.
fn status(pid: impl std::fmt::Display, key: &str) -> i64 {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.trim().parse().ok()).unwrap_or(-1)
}
fn sandboxed(pid: i64, who: &str) {
    assert_eq!(status(pid, "Seccomp"), 2, "{who} has a system-call filter");
    assert!(status(pid, "Seccomp_filters") > status("self", "Seccomp_filters"), "{who} has one of its own");
    assert_eq!(status(pid, "NoNewPrivs"), 1, "{who} can gain no privileges");
    // Another user's, under a root engine, is not readable in every container.
    if let Ok(environment) = std::fs::read(format!("/proc/{pid}/environ")) {
        let environment = String::from_utf8_lossy(&environment).into_owned();
        assert!(environment.contains("OSCAIRN_DATA_HOME="), "{who} has Oscairn's settings: {environment}");
        assert!(!environment.contains("SESSION_TOKEN"), "{who} has none of the engine's other variables");
    }
}

#[test]
fn plugins_run_in_the_sandbox() -> Res {
    let Some([worker, scan, fixture, hanging]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_SCAN", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_SCAN_HANG"]) else {
        return Ok(());
    };
    let _home = Home::new("sandbox")?;
    fixture_env("SESSION_TOKEN", Some("secret"));
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("50000"));
    place(&worker, 0);
    let p = load_in_worker(&placement_policy(), &fixture, "org.kick.test.effect", 48000.0, 64, false, 0, None).map_err(|f| f.message)?;
    sandboxed(p.worker_pid(), "a worker");

    let performances = std::path::PathBuf::from(std::env::var("OSCAIRN_DATA_HOME").unwrap()).join("Performances");
    std::fs::create_dir_all(&performances).map_err(|e| e.to_string())?;
    let state = performances.join("state").to_string_lossy().into_owned();
    assert!(p.set_parameter(7, 0.25), "a parameter set");
    p.save_state(&state).map_err(|f| f.message)?;
    p.set_parameter(7, 0.75);
    p.load_state(&state).map_err(|f| f.message)?;
    assert_eq!(p.parameter_value(7), 0.25, "the state's value back");

    // A plugin in a folder made since the shared worker started, which it cannot see, plays in a new one.
    place(&worker, 1);
    let load = |path: &str| load_in_worker(&placement_policy(), path, "org.kick.test.effect", 48000.0, 64, false, 0, None).map_err(|f| f.message);
    let first = load(&fixture)?;
    let later = std::env::temp_dir().join(format!("oscairn-sandbox-later-{}", std::process::id()));
    std::fs::create_dir_all(&later).map_err(|e| e.to_string())?;
    std::fs::copy(&fixture, later.join("later.clap")).map_err(|e| e.to_string())?;
    let (again, new) = (load(&fixture), load(&later.join("later.clap").to_string_lossy()));
    std::fs::remove_dir_all(&later).map_err(|e| e.to_string())?;
    assert_eq!(again?.worker_pid(), first.worker_pid(), "the plugins share a worker");
    assert_ne!(new.map_err(|e| format!("a plugin in a new folder: {e}"))?.worker_pid(), first.worker_pid(), "but for one it cannot see");

    // The scan helper as run_isolated starts it, caught inside a plugin that hangs as it is scanned.
    let mut child = Command::new(&scan)
        .args(["--worker", &hanging])
        .env_clear()
        .envs(oscairn_clap_host::isolated::environment())
        .stdin(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;
    let pid = i64::from(child.id());
    let filtered = (0..1000).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        status(pid, "Seccomp_filters") > status("self", "Seccomp_filters")
    });
    assert!(filtered, "the scan helper filters its calls before it loads the plugin");
    sandboxed(pid, "the scan helper");
    child.kill().and_then(|()| child.wait()).map_err(|e| e.to_string())?;
    fixture_env("SESSION_TOKEN", None);
    Ok(())
}
