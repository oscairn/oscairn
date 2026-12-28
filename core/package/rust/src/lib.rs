// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn packages, format version 4 (RFC 0050, docs/library-archive.md "Version 4"): a signed
//! manifest listing typed parts, each part's files in a listing named by its hash, the files carried
//! as packs, whole blobs or 16 MiB chunks, all in one container (a zip, a folder, or a repository's
//! blob store). Packages are untrusted: every field is checked, every refusal says why, nothing
//! panics, and nothing is repaired.
pub mod backup;
#[cfg(unix)]
pub mod bundle;
pub mod container;
pub mod extract;
mod json;
pub mod libraries;
pub mod listing;
pub mod manifest;
pub mod read;
pub mod rules;
pub mod signing;
pub mod space;
pub mod ui;
pub mod update;
pub mod write;
mod zip;

#[cfg(test)]
mod tests;

pub use container::Container;
pub use listing::Listing;
pub use manifest::Manifest;
pub use read::{read, Package, Selection, SkipPart};

use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum Error {
    /// The package is not usable, and why.
    Refused(String),
    /// A file of ours (the staging folder, a key) could not be read or written.
    Io(std::io::Error, PathBuf),
    /// Anything else a tool says: a missing key, an unknown platform.
    Other(String),
}

impl Error {
    pub fn io(e: std::io::Error, path: &Path) -> Error {
        Error::Io(e, path.to_owned())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Refused(why) => write!(f, "not a usable Oscairn package: {why}"),
            Error::Io(e, path) => write!(f, "{}: {e}", path.display()),
            Error::Other(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn refused(why: impl Into<String>) -> Error {
    Error::Refused(why.into())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(bytes))
}

/// 64 lowercase hex digits: a SHA-256 as the format writes it, and a blob's name.
pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}
