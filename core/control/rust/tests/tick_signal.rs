// SPDX-License-Identifier: AGPL-3.0-or-later
//! ignore_tick_signal, ported from core/control/tests/tick_signal.cpp: a process that called it survives signal 42
//! (SIGRTMIN + 8), which Roland's tickgen module sends to a stale pid on a FANTOM-0 (docs/fantom-0.md); one that did not dies
//! of it. The signal exists on Linux only. The test runs itself as the child.
#![cfg(target_os = "linux")]
#![allow(unsafe_code, clippy::unwrap_used)] // raise and the signal's number, the C library's

use std::os::unix::process::ExitStatusExt;
use std::process::Command;

extern "C" {
    fn raise(signal: i32) -> i32;
    fn __libc_current_sigrtmin() -> i32;
}

fn child(ignore: bool) -> std::process::ExitStatus {
    let me = std::env::current_exe().unwrap_or_default();
    Command::new(me).args(["--exact", "the_child_raises_the_tick_signal", "--nocapture"]).env("OSCAIRN_TICK_CHILD", if ignore { "ignore" } else { "plain" }).status().unwrap()
}

#[test]
fn the_child_raises_the_tick_signal() {
    let Ok(mode) = std::env::var("OSCAIRN_TICK_CHILD") else { return }; // run by hand or by the whole suite: nothing to do
    if mode == "ignore" {
        oscairn_engine_core::process::ignore_tick_signal();
    }
    // SAFETY: plain calls; the signal ends this child unless it is ignored.
    unsafe { raise(__libc_current_sigrtmin() + 8) };
}

#[test]
fn a_process_that_ignores_the_tick_signal_survives_it_and_a_plain_one_dies() {
    // SAFETY: a plain call.
    let tick = unsafe { __libc_current_sigrtmin() } + 8;
    assert_eq!(child(false).signal(), Some(tick), "signal 42 kills a plain process");
    let ignoring = child(true);
    assert_eq!(ignoring.code(), Some(0), "a process that called ignore_tick_signal survives it: {ignoring:?}");
}
