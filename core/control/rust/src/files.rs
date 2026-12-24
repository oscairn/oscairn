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

/// A path with `.` gone and each `..` taken against the name before it, without touching the disk (std::filesystem's lexically_normal).
fn lexically_normal(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out: Vec<Component> = Vec::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(c),
            },
            _ => out.push(c),
        }
    }
    out.iter().collect()
}

/// How a path is written, to compare it: lexically normal, and plain on Windows (build_paths.h's written).
pub fn written(path: &Path) -> PathBuf {
    if cfg!(windows) {
        lexically_normal(Path::new(&plain_path(&path.to_string_lossy())))
    } else {
        lexically_normal(path)
    }
}

/// Where a folder really is, to hold a loaded build's path against (build_paths.h's realFolder): the part that exists
/// made real, the rest as it is (std::filesystem::weakly_canonical).
pub fn real_folder(folder: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = lexically_normal(folder);
    let real = loop {
        if let Ok(real) = std::fs::canonicalize(&at) {
            break real;
        }
        match (at.file_name().map(ToOwned::to_owned), at.parent().map(Path::to_path_buf)) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                at = parent;
            }
            _ => return written(folder),
        }
    };
    written(&rest.iter().rev().fold(real, |p, name| p.join(name)))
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

    #[test]
    fn a_path_that_climbs_out_of_the_folder_is_not_inside_it() {
        let folder = PathBuf::from("a").join("Plugins");
        let build = |parts: &[&str]| parts.iter().collect::<PathBuf>().to_string_lossy().into_owned();
        assert!(!build_inside(&build(&["a", "Plugins", "..", "x.clap"]), &folder), "store/../a.clap");
        assert!(build_inside(&build(&["a", "Plugins", ".", "b", "..", "x.clap"]), &folder), "a path that goes down and back stays inside");
    }

    #[test]
    fn a_folder_written_through_a_link_is_held_where_it_really_is() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!("oscairn-build-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (store, build) = (root.join("Plugins"), root.join("Plugins").join("a.clap"));
        std::fs::create_dir_all(&store).map_err(|e| e.to_string())?;
        std::fs::write(&build, "a build").map_err(|e| e.to_string())?;
        let real = std::fs::canonicalize(&build).map_err(|e| e.to_string())?;
        let result = (|| {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&root, root.join("link")).map_err(|e| e.to_string())?;
                assert!(build_inside(&real.to_string_lossy(), &real_folder(&root.join("link").join("Plugins"))), "a build is inside a folder written through a link");
            }
            assert!(build_inside(&real.to_string_lossy(), &real_folder(&store)), "a build is inside its folder");
            assert!(!build_inside(&written(&store).to_string_lossy(), &real_folder(&store)), "a folder is not inside itself");
            assert!(!build_inside(&root.join("Plugins-old").join("a.clap").to_string_lossy(), &real_folder(&store)));
            assert!(!build_inside(&store.join("..").join("a.clap").to_string_lossy(), &real_folder(&store)), "nor a path that climbs out");
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&root);
        result
    }
}
