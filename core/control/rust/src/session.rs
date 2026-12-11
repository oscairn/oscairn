// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Session (RFC 0049 step 4): empty so far. Its graph, parts, Performances and the rest arrive
//! section by section, each proven on the transcripts against the C++ `Session`.

#[derive(Debug)]
pub struct Session {
    pub rate: f64,
    pub frames: u32,
}

impl Session {
    pub fn new(rate: f64, frames: u32) -> Self {
        Session { rate, frames }
    }

    /// Whether a path is in the library's own storage (`Session::inLibrary`).
    // shortcut: no library yet, so every path is outside it; the library section (step 4.6) answers it.
    pub fn in_library(&self, _path: &str) -> bool {
        false
    }
}
