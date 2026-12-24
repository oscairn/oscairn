// SPDX-License-Identifier: AGPL-3.0-or-later
//! Differential and unit tests for `PreinstalledFolder.h`.

use oscairn_audio_host::preinstalled_folder::preinstalled_folder;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered; it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/preinstalled_folder.txt"));

static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("preinstalled-folder-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O0", "-I"])
        .arg(manifest.join("../"))
        .arg(manifest.join("../preinstalled_folder_oracle.cpp"))
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

fn oracle(path: &Path) -> String {
    CPP.text(recorded::slashes(path.to_str().unwrap()), || ask_cpp(path))
}

fn ask_cpp(path: &Path) -> String {
    let output = Command::new(&*ORACLE).arg(path).output().expect("runs the oracle");
    assert!(output.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("UTF-8 oracle output").trim_end().to_string()
}

fn check(path: &Path) {
    let folder = recorded::slashes(preinstalled_folder(path).to_str().unwrap());
    assert_eq!(hex(folder.as_bytes()), oracle(path), "path: {}", path.display());
}

#[test]
fn cpp_reference_layouts_match() {
    let root = recorded::folder("preinstalled");
    let linux = root.join("linux/bin");
    let mac = root.join("Oscairn.app/Contents");
    std::fs::create_dir_all(&linux).unwrap();
    std::fs::create_dir_all(mac.join("MacOS")).unwrap();
    std::fs::create_dir_all(mac.join("Resources/Preinstalled")).unwrap();
    check(&linux.join("Oscairn"));
    check(&mac.join("MacOS/Oscairn"));
    assert_eq!(preinstalled_folder(&linux.join("Oscairn")), linux.join("Preinstalled"));
    assert_eq!(preinstalled_folder(&mac.join("MacOS/Oscairn")), mac.join("Resources/Preinstalled"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_shipped_folder_and_empty_parent_match() {
    let root = recorded::folder("preinstalled-missing");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    check(&bin.join("Oscairn"));
    check(Path::new(""));
    check(Path::new("Oscairn"));
    check(Path::new("/"));
    check(Path::new("/Oscairn"));
    std::fs::remove_dir_all(root).unwrap();
}
