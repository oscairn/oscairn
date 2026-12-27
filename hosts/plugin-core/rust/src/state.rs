// SPDX-License-Identifier: AGPL-3.0-or-later
//! An instance's state for the DAW's project (plugin_core.cpp's): "OSPS", its version, the Performance's ID and name,
//! then the files of the Performance's folder as Session::save_performance writes it, each by its path in the folder and
//! its bytes, then the parameters' values, each by its ID and its value as a float's bits, then the learned slots of each
//! Performance that has any, by its ID: each slot's ID, its plugin's name, its parameter's ID and name, and whether the DAW
//! automates it (1 or 0), then the version of each sample library the Performance uses, by the library's ID. Numbers are
//! 32-bit little-endian; a string is its length and its bytes.

use super::{Learned, Performance, SLOTS, UNIVERSAL};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const MAGIC: &[u8; 4] = b"OSPS";
const VERSION: u32 = 3;
const MAX_FILES: u32 = 65536;

#[derive(Default)]
pub struct State {
    pub performance: Performance,
    pub files: Vec<(Vec<u8>, Vec<u8>)>, // path in the folder, contents
    pub values: Vec<(u32, f32)>,        // parameter ID, value
    pub learned: BTreeMap<String, BTreeMap<u32, Learned>>, // by Performance ID, then parameter ID
    pub libraries: BTreeMap<String, String>, // ID, version as last seen here
}

fn put(out: &mut Vec<u8>, s: &[u8]) -> Result<(), String> {
    let n = u32::try_from(s.len()).map_err(|_| "a file of the Performance is too large for a plugin state")?;
    out.extend(n.to_le_bytes());
    out.extend(s);
    Ok(())
}

/// A file's path in its folder as text, when it stays inside: UTF-8, `/` between parts, none empty, `.` or `..`, and no
/// `\\`, `:` or NUL, which Windows reads as separators, drives or streams.
fn inside(path: &[u8]) -> Option<&str> {
    let path = std::str::from_utf8(path).ok()?;
    let fine = !path.contains(['\\', ':', '\0']) && !path.split('/').any(|part| matches!(part, "" | "." | ".."));
    fine.then_some(path)
}

fn bad(why: &str) -> String {
    format!("not an Oscairn plugin state: {why}")
}

/// What is left of the state being read.
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (taken, rest) = self.0.split_at_checked(n).ok_or_else(|| bad("it ends early"))?;
        self.0 = rest;
        Ok(taken)
    }
    fn number(&mut self) -> Result<u32, String> {
        Ok(self.take(4)?.iter().rev().fold(0, |n, &b| n << 8 | u32::from(b)))
    }
    fn string(&mut self) -> Result<&'a [u8], String> {
        let n = self.number()?;
        self.take(n as usize)
    }
    fn text(&mut self) -> Result<String, String> {
        Ok(String::from_utf8_lossy(self.string()?).into_owned())
    }
}

impl State {
    pub fn pack(&self) -> Result<Vec<u8>, String> {
        let mut out = MAGIC.to_vec();
        out.extend(VERSION.to_le_bytes());
        put(&mut out, self.performance.id.as_bytes())?;
        put(&mut out, self.performance.name.as_bytes())?;
        out.extend((self.files.len() as u32).to_le_bytes());
        for (path, contents) in &self.files {
            put(&mut out, path)?;
            put(&mut out, contents)?;
        }
        out.extend((self.values.len() as u32).to_le_bytes());
        for (id, value) in &self.values {
            out.extend(id.to_le_bytes());
            out.extend(value.to_bits().to_le_bytes());
        }
        out.extend((self.learned.len() as u32).to_le_bytes());
        for (performance, slots) in &self.learned {
            put(&mut out, performance.as_bytes())?;
            out.extend((slots.len() as u32).to_le_bytes());
            for (id, l) in slots {
                out.extend(id.to_le_bytes());
                put(&mut out, l.node.as_bytes())?;
                out.extend(l.param.to_le_bytes());
                put(&mut out, l.name.as_bytes())?;
                out.extend(u32::from(l.automated).to_le_bytes());
            }
        }
        out.extend((self.libraries.len() as u32).to_le_bytes());
        for (id, version) in &self.libraries {
            put(&mut out, id.as_bytes())?;
            put(&mut out, version.as_bytes())?;
        }
        Ok(out)
    }

    /// Untrusted: a project file can hold anything. Every length is checked against what is left, and a path must stay
    /// inside the folder it is written to.
    pub fn unpack(bytes: &[u8]) -> Result<State, String> {
        let mut r = Reader(bytes.strip_prefix(MAGIC).ok_or_else(|| bad("no state header"))?);
        let version = r.number()?;
        if version != VERSION {
            return Err(format!("this plugin state is version {version}; this Oscairn reads version {VERSION}"));
        }
        let mut state = State { performance: Performance { id: r.text()?, name: r.text()? }, ..State::default() };
        let count = r.number()?;
        if count > MAX_FILES {
            return Err(bad("too many files"));
        }
        for _ in 0..count {
            let path = r.string()?;
            if inside(path).is_none() {
                return Err(bad("a file outside its folder"));
            }
            state.files.push((path.to_vec(), r.string()?.to_vec()));
        }
        let values = r.number()?;
        if values > MAX_FILES {
            return Err(bad("too many parameters"));
        }
        for _ in 0..values {
            state.values.push((r.number()?, f32::from_bits(r.number()?)));
        }
        for _ in 0..r.number()? { // each takes bytes, so what is left bounds them
            let (performance, count, mut slots) = (r.text()?, r.number()?, BTreeMap::new());
            for _ in 0..count {
                let (id, node, param, name, automated) = (r.number()?, r.text()?, r.number()?, r.text()?, r.number()? != 0);
                if !(UNIVERSAL..SLOTS).contains(&(id as usize)) || slots.insert(id, Learned { node, param, name, automated }).is_some() {
                    return Err(bad("a learned slot that is none, or twice"));
                }
            }
            state.learned.insert(performance, slots);
        }
        for _ in 0..r.number()? { // as above
            state.libraries.insert(r.text()?, r.text()?);
        }
        if !r.0.is_empty() {
            return Err(bad("bytes after its end"));
        }
        Ok(state)
    }

    /// The files of `folder` and the folders in it, sorted by their paths.
    pub fn read_files(&mut self, folder: &Path) -> Result<(), String> {
        fn walk(folder: &Path, prefix: &[u8], out: &mut Vec<(Vec<u8>, Vec<u8>)>) -> std::io::Result<()> {
            for entry in fs::read_dir(folder)? {
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_str().ok_or_else(|| std::io::Error::other(format!("{} is not a UTF-8 name", entry.path().display())))?;
                let path = [prefix, name.as_bytes()].concat();
                if entry.file_type()?.is_dir() {
                    walk(&entry.path(), &[&path, &b"/"[..]].concat(), out)?;
                } else if entry.path().is_file() {
                    out.push((path, fs::read(entry.path())?));
                }
            }
            Ok(())
        }
        walk(folder, b"", &mut self.files).map_err(|e| format!("could not read {}: {e}", folder.display()))?;
        self.files.sort();
        Ok(())
    }

    /// The files written into `folder`, a new one.
    pub fn write_files(&self, folder: &Path) -> Result<(), String> {
        for (path, contents) in &self.files {
            let file = folder.join(inside(path).ok_or_else(|| bad("a file outside its folder"))?);
            let parent = file.parent().unwrap_or(folder);
            fs::create_dir_all(parent).and_then(|()| fs::write(&file, contents)).map_err(|e| format!("could not write {}: {e}", file.display()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(path: &[u8]) -> Result<State, String> {
        let state = State { files: vec![(path.to_vec(), b"x".to_vec())], ..State::default() };
        State::unpack(&state.pack()?)
    }

    #[test]
    fn a_path_must_stay_inside_its_folder() -> Result<(), String> {
        for bad in [&b"../x"[..], b"/x", b"a//x", b"a/./x", b"a/..", b"a\\..\\x", b"C:x", b"a\0x", b"\xff"] {
            assert!(with(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
        let folder = std::env::temp_dir().join(format!("oscairn-state-test-{}", std::process::id()));
        with(b"nodes/node-1/state")?.write_files(&folder)?;
        assert_eq!(fs::read(folder.join("nodes/node-1/state")).map_err(|e| e.to_string())?, b"x");
        let bad = State { files: vec![(b"../escaped".to_vec(), b"x".to_vec())], ..State::default() };
        assert!(bad.write_files(&folder).is_err() && !folder.join("../escaped").exists(), "write_files checks too");
        fs::remove_dir_all(&folder).map_err(|e| e.to_string())
    }
}
