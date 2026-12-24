// SPDX-License-Identifier: AGPL-3.0-or-later
//! The preinstalled packages' folder: against what the C++ answered (tests/recorded/preinstalled_folder.txt), and
//! unit tests.

use oscairn_audio_host::preinstalled_folder::preinstalled_folder;
use std::path::Path;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/preinstalled_folder.txt"));

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

fn oracle(path: &Path) -> String {
    CPP.text(recorded::slashes(path.to_str().unwrap()))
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
