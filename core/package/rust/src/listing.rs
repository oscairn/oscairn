// SPDX-License-Identifier: AGPL-3.0-or-later
//! A part's listing, format `oscairn.part` version 1 (RFC 0050, "Part listings"): every file the
//! part installs, and how each travels: in a pack, as one blob, or as 16 MiB chunks.
use crate::json::{Obj, Value};
use crate::rules::safe_path;
use crate::{is_sha256, refused, Result};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};

pub const CHUNK: u64 = 16 << 20;
pub const MAX_CHUNKS_PER_FILE: u64 = 4096;
pub const MAX_FILES: usize = 1 << 20;
pub const MAX_NAMES: usize = 64 << 20;
pub const MAX_PACK: u64 = 64 << 20;
pub const MAX_PACK_ENTRIES: usize = 65_536;
const DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Travel {
    /// In the pack at this index of `packs`.
    Pack(usize),
    /// One blob, named by the file's own SHA-256.
    Whole,
    /// These blobs, in order, each CHUNK bytes but the last.
    Chunks(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    pub travel: Travel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub files: Vec<File>,
    pub packs: Vec<Pack>,
}

impl Listing {
    /// Reads a listing's bytes (already checked against the manifest's hash) and every listing rule.
    pub fn parse(bytes: &[u8]) -> Result<Listing> {
        let v = crate::json::parse(bytes, DEPTH).map_err(|e| refused(format!("a part's listing is not valid JSON: {e}")))?;
        let d = Obj::new(&v, "a part's listing", &["format", "version", "files", "packs"])?;
        if d.get("format") != Some(&Value::String("oscairn.part".into())) || d.get("version") != Some(&Value::U64(1)) {
            return Err(refused("a part's listing is not format oscairn.part, version 1"));
        }
        let packs = d.opt_array("packs")?;
        let mut l = Listing { files: Vec::new(), packs: Vec::new() };
        let mut held = HashSet::new();
        for p in packs {
            let o = Obj::new(p, "a pack", &["sha256", "size"])?;
            let pack = Pack { sha256: o.str("sha256")?.to_owned(), size: o.u64("size")? };
            if !is_sha256(&pack.sha256) || pack.size == 0 || pack.size > MAX_PACK || !held.insert(pack.sha256.clone()) {
                return Err(refused("a pack is not a SHA-256 and a size of at most 64 MiB, or is listed twice"));
            }
            l.packs.push(pack);
        }
        let files = d.array("files")?;
        if files.is_empty() || files.len() > MAX_FILES {
            return Err(refused("a part lists no files, or more than 1,048,576"));
        }
        let mut in_pack = vec![0usize; l.packs.len()];
        let mut names = 0usize;
        for f in files {
            let o = Obj::new(f, "a listed file", &["path", "sha256", "size", "pack", "chunks"])?;
            let file = File { path: o.str("path")?.to_owned(), sha256: o.str("sha256")?.to_owned(), size: o.u64("size")?, travel: Travel::Whole };
            let travel = match (o.get("pack"), o.get("chunks")) {
                (Some(_), Some(_)) => return Err(refused(format!("a file both in a pack and in chunks: {}", file.path))),
                (Some(_), None) => {
                    let n = o.u64("pack")? as usize;
                    let count = in_pack.get_mut(n).ok_or_else(|| refused(format!("a file in a pack the listing does not have: {}", file.path)))?;
                    *count += 1;
                    if *count > MAX_PACK_ENTRIES || file.size > MAX_PACK {
                        return Err(refused(format!("a pack of more than 65,536 files, or a packed file over 64 MiB: {}", file.path)));
                    }
                    Travel::Pack(n)
                }
                (None, Some(_)) => {
                    let mut chunks = Vec::new();
                    for c in o.array("chunks")? {
                        match c.as_str() {
                            Some(h) if is_sha256(h) => chunks.push(h.to_owned()),
                            _ => return Err(refused(format!("a chunk that is not a SHA-256: {}", file.path))),
                        }
                    }
                    // Only a file larger than one chunk is chunked, in exactly the chunks its size takes.
                    if file.size <= CHUNK || chunks.len() as u64 != file.size.div_ceil(CHUNK) || chunks.len() as u64 > MAX_CHUNKS_PER_FILE {
                        return Err(refused(format!("a file whose chunks do not match its size: {}", file.path)));
                    }
                    Travel::Chunks(chunks)
                }
                (None, None) if file.size > CHUNK => return Err(refused(format!("a file larger than a chunk that is not chunked: {}", file.path))),
                (None, None) => Travel::Whole,
            };
            if !safe_path(&file.path) || !is_sha256(&file.sha256) {
                return Err(refused(format!("a listed file's path is unsafe or its SHA-256 malformed: {}", file.path)));
            }
            names += file.path.len();
            if names > MAX_NAMES {
                return Err(refused("a part's listing has more than 64 MiB of names"));
            }
            l.files.push(File { travel, ..file });
        }
        if in_pack.contains(&0) {
            return Err(refused("a pack no file is in"));
        }
        // No file twice, no two paths that differ only in case, and no path both a file and a folder.
        let mut seen = BTreeSet::new();
        let mut lowered = BTreeSet::new();
        for f in &l.files {
            if !seen.insert(f.path.as_str()) {
                return Err(refused(format!("a file listed twice: {}", f.path)));
            }
            if !lowered.insert(f.path.to_lowercase()) {
                return Err(refused(format!("two files whose paths differ only in case: {}", f.path)));
            }
        }
        for f in &l.files {
            let mut at = 0;
            while let Some(slash) = f.path.get(at..).and_then(|rest| rest.find('/')) {
                at += slash;
                if f.path.get(..at).is_some_and(|folder| seen.contains(folder)) {
                    return Err(refused(format!("a path that is both a file and a folder: {}", f.path.get(..at).unwrap_or_default())));
                }
                at += 1;
            }
        }
        Ok(l)
    }

    /// The bytes its files take.
    pub fn installed(&self) -> u64 {
        self.files.iter().fold(0u64, |sum, f| sum.saturating_add(f.size))
    }

    pub fn chunks(&self) -> u64 {
        self.files.iter().map(|f| if let Travel::Chunks(c) = &f.travel { c.len() as u64 } else { 0 }).sum()
    }

    /// The digest of the bundle at `path` in this part, as bundleDigest computes it over the
    /// installed files: a file's SHA-256, or for a folder the SHA-256 of each file's path within it
    /// and SHA-256, one per line, in path order (component by component, as std::filesystem
    /// orders paths). Layout files under `Layouts/` and UI modules under `ui/` beside the bundle travel in the build part
    /// without changing the bundle digest. None when the listing holds anything else, or nothing at `path`.
    pub fn bundle_digest(&self, path: &str) -> Option<String> {
        let prefix = format!("{path}/");
        let mut file_digest: Option<&str> = None;
        let mut inside: Vec<(&str, &str)> = Vec::new();
        for f in &self.files {
            if f.path == path {
                file_digest = Some(&f.sha256);
            } else if let Some(rel) = f.path.strip_prefix(&prefix) {
                inside.push((rel, &f.sha256));
            } else if f.path.starts_with("Layouts/") || f.path.starts_with("ui/") {
                // Layout files and UI modules beside the build (RFC 0048) travel in the build part, verified by the listing.
            } else {
                return None;
            }
        }
        match (file_digest, inside.is_empty()) {
            (Some(sha), true) => Some(sha.to_owned()),
            (None, false) => Some(folder_digest(inside)),
            _ => None,
        }
    }

    /// The digest of the whole part as one folder (an app's), as bundle_digest computes a folder's.
    pub fn tree_digest(&self) -> String {
        folder_digest(self.files.iter().map(|f| (f.path.as_str(), f.sha256.as_str())).collect())
    }
}

fn folder_digest(mut inside: Vec<(&str, &str)>) -> String {
    inside.sort_by(|a, b| by_components(a.0, b.0));
    let lines: String = inside.iter().map(|(p, h)| format!("{p}\n{h}\n")).collect();
    crate::sha256(lines.as_bytes())
}

fn by_components(a: &str, b: &str) -> Ordering {
    a.split('/').cmp(b.split('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_paths_sort_by_component() {
        // "a/b" before "a-b" as std::filesystem::path orders them, though '-' is below '/'.
        assert_eq!(by_components("a/b", "a-b"), Ordering::Less);
        assert_eq!(by_components("a-b", "a/b"), Ordering::Greater);
        assert_eq!(by_components("Contents/MacOS/x", "Contents/Info.plist"), Ordering::Greater);
    }

    /// A listing of `count` whole files whose paths are `path(i)`.
    fn listed(count: usize, path: impl Fn(usize) -> String) -> Vec<u8> {
        let zero = "0".repeat(64);
        let files: Vec<String> = (0..count).map(|i| format!(r#"{{"path":"{}","sha256":"{zero}","size":0}}"#, path(i))).collect();
        format!(r#"{{"format":"oscairn.part","version":1,"files":[{}]}}"#, files.join(",")).into_bytes()
    }

    /// The old zip-entry limits, as a listing has them: more than 65,536 files, 64 MiB of names, a path of about 610 bytes.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_listing_of_seventy_thousand_files_is_read_and_one_of_over_64_mib_of_names_is_not() {
        assert_eq!(Listing::parse(&listed(70_000, |i| format!("Assets/{i}"))).unwrap().files.len(), 70_000);
        // 250 + 242 bytes of folder and name: 135,000 of them are past 64 MiB, well under the 1,048,576 files.
        let long = |i: usize| {
            let n = i.to_string();
            format!("Assets/{}/{n}{}", "a".repeat(250), "b".repeat(242 - n.len()))
        };
        let why = Listing::parse(&listed(135_000, long)).unwrap_err().to_string();
        assert!(why.contains("64 MiB of names"), "{why}");
        assert_eq!(Listing::parse(&listed(134_000, long)).map(|l| l.files.len()).ok(), Some(134_000), "just under it is read");
        let path = format!("Assets/{}/{}/{}", "a".repeat(250), "b".repeat(250), "c".repeat(100));
        assert_eq!(path.len(), 609); // the C++ test calls it 610
        assert_eq!(Listing::parse(&listed(1, |_| path.clone())).unwrap().files.first().map(|f| f.path.len()), Some(609));
    }
}
