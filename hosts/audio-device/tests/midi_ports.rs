// SPDX-License-Identifier: AGPL-3.0-or-later
//! Issue 902: on a kernel without the ALSA sequencer the ports, looked at every second, are listed without a message from ALSA.
#![cfg(target_os = "linux")]
use oscairn_audio_device::midi::ports;
use std::process::Command;

const CHILD: &str = "OSCAIRN_TEST_LIST_PORTS";

#[test]
fn listing_ports_without_a_sequencer_prints_nothing() {
    if std::path::Path::new("/dev/snd/seq").exists() {
        eprintln!("skipped: this kernel has the ALSA sequencer");
        return;
    }
    if std::env::var_os(CHILD).is_some() {
        assert!(ports(true).is_empty() && ports(false).is_empty());
        return;
    }
    // ALSA writes to the process's own stderr, so it is read from a process of its own.
    let test = std::env::current_exe().unwrap();
    let args = ["--exact", "listing_ports_without_a_sequencer_prints_nothing", "--nocapture"];
    let out = Command::new(test).args(args).env(CHILD, "1").output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
    assert!(!said.contains("ALSA lib"), "{said}");
}
