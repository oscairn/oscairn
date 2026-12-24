// SPDX-License-Identifier: AGPL-3.0-or-later
// The desktop profile against what the C++ gave (tests/recorded/desktop.txt).

use oscairn_hosts_common::desktop_profile::desktop_profile;
use oscairn_hosts_common::profile::Profile;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/desktop.txt"));

fn list(out: &mut String, label: &str, values: &[String]) {
    out.push_str(&format!("{label} {}\n", values.len()));
    for value in values {
        out.push_str(&format!("{value}\n"));
    }
}

fn dump(profile: &Profile) -> String {
    let mut out = format!(
        "id {}\nname {}\nos {}\ncpu {}\nruntime {}\nboard {}\ncores {}\nmemory {}\ncaptureSeconds {}\naudioInputs {}\naudioOutputs {}\naudioBlock {}\nheadphones {}\nreliability {}\ninstall {} {} {} {}\n",
        profile.base.id,
        profile.base.name,
        profile.platform.os,
        profile.platform.cpu,
        profile.platform.runtime,
        profile.platform.board,
        profile.compute.cores,
        profile.compute.memory,
        profile.compute.capture_seconds,
        profile.audio.inputs,
        profile.audio.outputs,
        profile.audio.block,
        i32::from(profile.audio.headphones),
        profile.reliability,
        profile.install.method,
        profile.install.update,
        profile.install.user_data,
        profile.install.systems
    );
    list(&mut out, "apps", &profile.apps);
    list(&mut out, "alwaysAvailable", &profile.always_available);
    out.push_str(&format!("onScreenKeyboard {}\nrolandNextBoot {}\nend\n", i32::from(profile.on_screen_keyboard), i32::from(profile.roland_next_boot)));
    out
}

#[test]
fn desktop_matches_cpp() {
    let profile = desktop_profile();
    // This computer's own, for which a record has nothing to hold the Rust to.
    let (p, c) = (&profile.platform, &profile.compute);
    let own = [(format!("os {}\ncpu {}\n", p.os, p.cpu), "PLATFORM\n"), (format!("cores {}\nmemory {}\n", c.cores, c.memory), "COMPUTE\n")];
    assert!(c.cores >= 1 && c.memory >= 256, "{} cores, {} MiB", c.cores, c.memory);
    let expected = recorded::unmarked(&CPP.text(""), &own);
    let actual = dump(&profile);
    assert!(expected == actual, "desktop profile:\n--- C++\n{expected}\n--- Rust\n{actual}");
}

#[test]
fn executable_is_the_running_one() {
    let actual = oscairn_hosts_common::executable::executable_file();
    let current = std::env::current_exe().expect("the Rust test executable");
    assert_eq!(actual, current, "Rust executableFile differs from current_exe");
}
