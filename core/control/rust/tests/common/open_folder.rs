// SPDX-License-Identifier: AGPL-3.0-or-later
// open_folder, shared by include! (packages_install.rs, archives.rs).

/// A folder opened to set its time.
#[cfg(not(windows))]
fn open_folder(folder: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(folder)
}
#[cfg(windows)]
fn open_folder(folder: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // without it Windows opens no folder
    std::fs::OpenOptions::new().write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(folder)
}
