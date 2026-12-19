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
