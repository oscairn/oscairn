// SPDX-License-Identifier: AGPL-3.0-or-later
//! The room free where a package is staged, as the installers read it (`std::filesystem::space`'s
//! `available`: the bytes this user may still write). None where it cannot be read.
use std::path::Path;

/// The bytes free on the drive holding `path`, which must exist, or None when they cannot be read.
#[cfg(unix)]
pub fn available(path: &Path) -> Option<u64> {
    let v = rustix::fs::statvfs(path).ok()?;
    Some(v.f_bavail.saturating_mul(v.f_frsize))
}

/// The same on Windows, through the crate that may call the system (this one forbids unsafe code).
#[cfg(windows)]
pub fn available(path: &Path) -> Option<u64> {
    oscairn_private_file::disk_space(path).ok().map(|(available, _)| available)
}
