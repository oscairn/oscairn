// SPDX-License-Identifier: AGPL-3.0-or-later
// Differential for DesktopProfile.cpp and Executable.h.

use oscairn_hosts_common::desktop_profile::desktop_profile;
use oscairn_hosts_common::profile::Profile;
use std::path::PathBuf;
use std::process::Command;
use std::sync::LazyLock;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered; it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/desktop.txt"));

static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("hosts-common-desktop-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O0", "-pthread", "-ffunction-sections", "-fdata-sections", "-I"])
        .arg(manifest.join(".."))
        .arg("-I")
        .arg(root.join("hosts/audio"))
        .arg("-I")
        .arg(root.join("core/control/include"))
        .arg("-I")
        .arg(root.join("core/hardware/include"))
        .arg("-I")
        .arg(root.join("core/engine/include"))
        .arg("-I")
        .arg(root.join("core/plugin-host/include"))
        .arg("-I")
        .arg(root.join("core/clap-host/third_party/clap/include"))
        .arg("-I")
        .arg(root.join("core/clap-ext/include"))
        .arg("-I")
        .arg(root.join("core/control/third_party"))
        .arg(manifest.join("tests/desktop_oracle.cpp"))
        .arg(manifest.join("../DesktopProfile.cpp"))
        .arg(if cfg!(target_os = "macos") { "-Wl,-dead_strip" } else { "-Wl,--gc-sections" })
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

fn oracle(executable: bool) -> String {
    let mut command = Command::new(&*ORACLE);
    if executable {
        command.arg("exe");
    }
    let output = command.output().expect("runs the C++ oracle");
    assert!(output.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("the oracle's output is UTF-8")
}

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

fn unhex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let digit = |c: u8| match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                _ => panic!("oracle hex"),
            };
            let [high, low] = pair else { panic!("oracle hex") };
            digit(*high) << 4 | digit(*low)
        })
        .collect()
}

#[test]
fn desktop_matches_cpp() {
    let profile = desktop_profile();
    // This computer's own, for which a record has nothing to hold the Rust to: only OSCAIRN_ORACLE=live compares it.
    let (p, c) = (&profile.platform, &profile.compute);
    let own = [(format!("os {}\ncpu {}\n", p.os, p.cpu), "PLATFORM\n"), (format!("cores {}\nmemory {}\n", c.cores, c.memory), "COMPUTE\n")];
    assert!(c.cores >= 1 && c.memory >= 256, "{} cores, {} MiB", c.cores, c.memory);
    let expected = recorded::unmarked(&CPP.text("", || recorded::marked(&oracle(false), &own)), &own);
    let actual = dump(&profile);
    assert!(expected == actual, "desktop profile:\n--- C++\n{expected}\n--- Rust\n{actual}");
}

#[test]
fn executable_matches_os_and_cpp() {
    let actual = oscairn_hosts_common::executable::executable_file();
    let current = std::env::current_exe().expect("the Rust test executable");
    assert_eq!(actual, current, "Rust executableFile differs from current_exe");
    if !recorded::live() {
        return; // the rest is the C++'s own
    }
    let expected = oracle(true);
    let encoded = expected.lines().next().expect("the oracle path");
    let cpp = PathBuf::from(String::from_utf8(unhex(encoded)).expect("the oracle path is UTF-8"));
    let oracle_current = std::fs::canonicalize(&*ORACLE).expect("the oracle executable");
    assert_eq!(cpp, oracle_current, "C++ executableFile differs from its OS path");
    assert!(actual.is_absolute() && cpp.is_absolute(), "both executable paths are absolute");
}
