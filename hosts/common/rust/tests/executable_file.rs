// SPDX-License-Identifier: AGPL-3.0-or-later
//! executableFile() when the program is started by its bare name through PATH, from another working directory, as a script starts
//! the app: its own file, where its helpers are found beside it, not a file of that name in the working directory
//! (hosts/common/tests/executable_file.cpp). The test starts itself that way, with OSCAIRN_EXECUTABLE_CHILD set to the folder
//! it must find itself in.
#![cfg(unix)]

use oscairn_hosts_common::executable::executable_file;
use std::path::Path;
use std::process::Command;

#[test]
fn started_by_its_bare_name_it_finds_its_own_file() {
    let own = std::env::current_exe().expect("this test's own file");
    if let Some(folder) = std::env::var_os("OSCAIRN_EXECUTABLE_CHILD") {
        let (found, name) = (executable_file(), std::env::args().next().unwrap_or_default());
        println!("started as {name}, from {:?}: {}", std::env::current_dir(), found.display());
        assert!(found.is_file(), "{}", found.display());
        assert_eq!((found.file_name(), found.parent()), (Some(own.file_name().unwrap_or_default()), Some(Path::new(&folder))));
        assert_eq!(found.file_name().and_then(|n| n.to_str()), Some(name.as_str()), "it was started by its bare name");
        return;
    }
    let (folder, name) = (own.parent().expect("a folder"), own.file_name().expect("a name"));
    let child = Command::new(name)
        .args(["--exact", "started_by_its_bare_name_it_finds_its_own_file", "--nocapture", "--test-threads=1"])
        .env("PATH", folder)
        .env("OSCAIRN_EXECUTABLE_CHILD", folder)
        .current_dir("/")
        .output()
        .expect("starts through PATH");
    assert!(child.status.success(), "started by its bare name, it does not find its own file:\n{}{}", String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
    assert!(String::from_utf8_lossy(&child.stdout).contains("started as "), "the child ran the check");
}
