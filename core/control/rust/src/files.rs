// SPDX-License-Identifier: AGPL-3.0-or-later
//! The data folder and writing a file whole (library.cpp's dataHome and writeAtomically), and the
//! readers of the files the control layer keeps (RFC 0049 step 2).

pub mod info;
pub mod item_types;
pub mod library;
pub mod packages;
pub mod preinstall;
pub mod repository;
pub mod setlist;
pub mod signing;
pub mod versions;

use std::path::{Path, PathBuf};

#[cfg(test)]
thread_local! {
    /// A unit test's own data folder, in place of OSCAIRN_DATA_HOME: the environment is shared with the tests beside it.
    pub(crate) static TEST_DATA_HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Where this user's library and settings live: OSCAIRN_DATA_HOME, else the platform's place.
pub fn data_home() -> Result<PathBuf, String> {
    #[cfg(test)]
    if let Some(home) = TEST_DATA_HOME.with_borrow(Clone::clone) {
        return Ok(home);
    }
    if let Some(home) = std::env::var_os("OSCAIRN_DATA_HOME").filter(|h| !h.is_empty()) {
        return Ok(PathBuf::from(home));
    }
    if cfg!(windows) {
        // The roaming application data folder (RFC 0041).
        let data = std::env::var_os("APPDATA").filter(|d| !d.is_empty());
        return data.map(|d| PathBuf::from(d).join("Oscairn")).ok_or_else(|| "cannot find the user's application data folder (APPDATA) for the library".into());
    }
    let user = std::env::var_os("HOME").filter(|h| !h.is_empty()).ok_or("cannot find the user's home folder for the library")?;
    if cfg!(target_os = "macos") {
        return Ok(PathBuf::from(user).join("Library/Application Support/Oscairn"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|x| !x.is_empty()) {
        return Ok(PathBuf::from(xdg).join("oscairn"));
    }
    Ok(PathBuf::from(user).join(".local/share/oscairn"))
}

/// A Windows path without the extended-length prefix `std::fs::canonicalize` gives it (`\\?\C:\...`, `\\?\UNC\server\...`),
/// its separators backslashes (build_paths.h's plainPath): as std::filesystem::canonical gives it.
pub(crate) fn plain_path(path: &str) -> String {
    let path = path.replace('/', r"\");
    match (path.strip_prefix(r"\\?\UNC\"), path.strip_prefix(r"\\?\")) {
        (Some(share), _) => format!(r"\\{share}"),
        (_, Some(plain)) => plain.to_owned(),
        _ => path,
    }
}

/// How a path is written, to compare it: plain on Windows (build_paths.h's written).
pub fn written(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(plain_path(&path.to_string_lossy()))
    } else {
        path.to_path_buf()
    }
}

/// Where a folder really is, to hold a loaded build's path against (build_paths.h's realFolder).
pub fn real_folder(folder: &Path) -> PathBuf {
    written(&std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf()))
}

/// Whether the build a host names is strictly inside `folder` (a `real_folder`).
pub fn build_inside(build: &str, folder: &Path) -> bool {
    written(Path::new(build)).strip_prefix(folder).is_ok_and(|rest| rest.components().next().is_some())
}

/// `text` as `file`, whole or not at all: written beside it, flushed, moved over it, and the folder flushed.
pub fn write_atomically(file: &Path, text: &str) -> Result<(), String> {
    write_atomically_bytes(file, text.as_bytes())
}

/// `bytes` as `file`, as write_atomically.
pub fn write_atomically_bytes(file: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let failed = || format!("cannot write {}", file.display());
    let folder = file.parent().ok_or_else(failed)?;
    std::fs::create_dir_all(folder).map_err(|_| failed())?;
    let name = file.file_name().ok_or_else(failed)?.to_string_lossy();
    let temporary = folder.join(format!(".{name}.tmp"));
    let written = std::fs::File::create(&temporary).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    if written.and_then(|()| std::fs::rename(&temporary, file)).is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(failed());
    }
    // The folder too, so the move survives a power cut (RFC 0037); Windows has none to flush.
    if !cfg!(windows) {
        let _ = std::fs::File::open(folder).and_then(|d| d.sync_all());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    // The text alone, so every host checks it.
    #[test]
    fn a_windows_path_is_plain_without_its_prefix_and_with_either_separator() {
        let drive = r"C:\Oscairn\Plugins\a.clap";
        assert_eq!(plain_path(r"\\?\C:\Oscairn\Plugins\a.clap"), drive);
        assert_eq!(plain_path("C:/Oscairn/Plugins/a.clap"), drive);
        assert_eq!(plain_path(r"//?/C:/Oscairn\Plugins/a.clap"), drive);
        assert_eq!(plain_path(drive), drive);
        assert_eq!(plain_path(r"\\?\UNC\server\share\a.clap"), r"\\server\share\a.clap");
        assert_eq!(plain_path(r"\\server\share\a.clap"), r"\\server\share\a.clap");
    }

    // A write that cannot finish reports it and leaves neither a temporary file nor a changed target.
    #[test]
    fn a_write_that_cannot_finish_fails_and_leaves_the_file_as_it_was() {
        let folder = std::env::temp_dir().join(format!("oscairn-write-failure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("state.json");
        write_atomically(&file, "old").unwrap();
        // The target is a folder, so the move over it fails after the temporary file was written.
        let blocked = folder.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert_eq!(write_atomically(&blocked, "new").unwrap_err(), format!("cannot write {}", blocked.display()));
        assert!(!folder.join(".blocked.tmp").exists(), "the temporary file is removed");
        // A parent that is a file cannot hold the file at all.
        assert!(write_atomically_bytes(&file.join("inner"), b"x").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_build_is_placed_in_its_real_folder_only() {
        let folder = PathBuf::from("a").join("Plugins");
        let build = |parts: &[&str]| parts.iter().collect::<PathBuf>().to_string_lossy().into_owned();
        assert!(build_inside(&build(&["a", "Plugins", "x.clap"]), &folder));
        assert!(!build_inside(&build(&["a", "Plugins"]), &folder), "not the folder itself");
        assert!(!build_inside(&build(&["a", "Plugins-old", "x.clap"]), &folder), "nor one whose name starts the same");
        #[cfg(windows)]
        {
            let folder = Path::new(r"C:\Oscairn\Plugins");
            assert!(build_inside(r"\\?\C:\Oscairn\Plugins\x.clap", folder));
            assert!(build_inside("C:/Oscairn/Plugins/x.clap", folder));
        }
    }
}
