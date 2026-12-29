// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a package job downloads (RFC 0050, "Download behavior"): the blobs this device can make from what it has
//! installed, the rest fetched up to 4 at once, the bytes counted as they arrive, and the download cache's clearing.

use super::packages_read::{asset_library_root, asset_library_version, read_bounded};
use crate::files::repository::Source;
use oscairn_package::container::Container;
use oscairn_package::listing::{File, Listing, Travel, CHUNK};
use oscairn_package::manifest::{Kind, Manifest};
use oscairn_package::read::SkipPart;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::thread;

pub(super) const CANCELED: &str = "the install was canceled; nothing was installed";

/// A job's download: whether it is to stop, the bytes here, and those it fetches in all as far as it knows yet (each
/// package it needs adds its own once its listings are read).
#[derive(Default)]
pub(super) struct Download {
    /// The most blobs at once on this device (its profile's `repositories.downloads`); 0: as many as the source takes.
    pub at_once: usize,
    pub cancel: std::sync::Arc<AtomicBool>,
    pub here: AtomicU64,
    pub total: AtomicU64,
    /// An install's steps (#986), written by its job's thread and read by `packages.job`; never by the audio thread.
    pub plan: Mutex<Plan>,
}

/// What an install job shows of itself (#986): its title, its steps, and `here` when the active step began.
#[derive(Default)]
pub(super) struct Plan {
    pub title: String,
    pub steps: Vec<super::packages_install::PackageJobStep>,
    pub base: u64,
}

/// `blobs` (each SHA-256 once) into `cache`, each whole and checked as `<sha256>`; up to `Source::at_once` at a time,
/// fewer where the device says so. The first failure is the answer: those in flight end, no other is begun, and what is whole stays for the next attempt.
pub(super) fn fetch_all(from: &dyn Source, blobs: &[(String, u64)], cache: &Path, download: &Download) -> Result<(), String> {
    download.total.fetch_add(blobs.iter().fold(0, |sum: u64, (_, size)| sum.saturating_add(*size)), Relaxed);
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<String>> = Mutex::new(None);
    let failure = || failed.lock().unwrap_or_else(PoisonError::into_inner);
    let work = || {
        while !download.cancel.load(Relaxed) && failure().is_none() {
            let Some((sha256, size)) = blobs.get(next.fetch_add(1, Relaxed)) else { return };
            let partial = cache.join(format!("{sha256}.partial"));
            let mut counted = 0u64;
            let got = from.fetch(sha256, *size, &partial, &mut |here| {
                download.here.fetch_add(here.wrapping_sub(counted), Relaxed); // wraps back when a blob starts over
                counted = here;
            });
            let whole = cache.join(sha256);
            if let Err(e) = got.and_then(|()| fs::rename(&partial, &whole).map_err(|e| format!("{}: {e}", whole.display()))) {
                failure().get_or_insert(e);
            }
        }
    };
    let at_once = if download.at_once == 0 { from.at_once() } else { from.at_once().min(download.at_once) };
    thread::scope(|s| {
        for _ in 1..at_once.min(blobs.len()) {
            if thread::Builder::new().spawn_scoped(s, work).is_err() {
                break; // fewer at once
            }
        }
        work();
    });
    if download.cancel.load(Relaxed) {
        return Err(CANCELED.to_owned());
    }
    let first = failure().take();
    first.map_or(Ok(()), Err)
}

/// The blobs of `missing` this device cannot make from what it has; the others are in `cache`, read from the asset store
/// (a file by its hash, or a chunked file's chunks) or from an installed part's files by its kept listing, and checked.
/// shortcut: a pack of small files is fetched whole even when each is here; rebuild it from them if packs come to weigh.
pub(super) fn reuse(home: &Path, container: &Container, manifest: &Manifest, held: &[SkipPart], missing: Vec<(String, u64)>, cache: &Path, cancel: &AtomicBool) -> Vec<(String, u64)> {
    let wanted: HashSet<&str> = missing.iter().map(|(sha256, _)| sha256.as_str()).collect();
    let mut places: HashMap<String, (PathBuf, u64)> = HashMap::new();
    let store = home.join("assets").join("store");
    for sha256 in &wanted {
        let file = store.join(sha256);
        if file.is_file() {
            places.insert((*sha256).to_owned(), (file, 0));
        }
    }
    for part in manifest.parts.iter().filter(|p| container.has(&p.listing)) {
        let Some(listing) = container.blob_bytes(&part.listing, part.listing_size).ok().and_then(|b| Listing::parse(&b).ok()) else { continue };
        for file in listing.files.iter().filter(|f| matches!(f.travel, Travel::Chunks(_))) {
            note(&mut places, &wanted, file, &store.join(&file.sha256));
        }
    }
    for part in held {
        let assets = home.join("assets");
        let root = match part.kind {
            Kind::Assets if asset_library_version(&assets, &part.id) == part.version => asset_library_root(&assets, &part.id),
            Kind::Library => Some(home.join("Libraries").join(&part.id)),
            _ => None,
        };
        let Some(root) = root else { continue };
        let kept = read_bounded(&home.join("Parts").join(format!("{}.json", part.listing)), 64 << 20).ok();
        let Some(listing) = kept.filter(|b| oscairn_package::sha256(b) == part.listing).and_then(|b| Listing::parse(&b).ok()) else { continue };
        for file in &listing.files {
            note(&mut places, &wanted, file, &root.join(&file.path));
        }
    }
    missing
        .into_iter()
        .filter(|(sha256, size)| {
            let Some((file, at)) = places.get(sha256).filter(|_| !cancel.load(Relaxed)) else { return true };
            let partial = cache.join(format!("{sha256}.reused"));
            let made = copied(file, *at, *size, &partial).is_ok_and(|h| h == *sha256) && fs::rename(&partial, cache.join(sha256)).is_ok();
            if !made {
                let _ = fs::remove_file(&partial); // changed since, or no longer whole: fetched instead
            }
            !made
        })
        .collect()
}

/// Where the wanted blobs `file` holds are, when it is still at `path`: the file itself, and each of its chunks.
fn note(places: &mut HashMap<String, (PathBuf, u64)>, wanted: &HashSet<&str>, file: &File, path: &Path) {
    let whole = std::iter::once((&file.sha256, 0));
    let chunks: &[String] = if let Travel::Chunks(c) = &file.travel { c } else { &[] };
    for (sha256, at) in whole.chain(chunks.iter().zip((0u64..).step_by(CHUNK as usize))) {
        if wanted.contains(sha256.as_str()) && !places.contains_key(sha256) && path.is_file() {
            places.insert(sha256.clone(), (path.to_owned(), at));
        }
    }
}

/// `size` bytes of `from` at `at` into the new file `to`: their SHA-256.
fn copied(from: &Path, at: u64, size: u64, to: &Path) -> std::io::Result<String> {
    let mut source = fs::File::open(from)?;
    source.seek(SeekFrom::Start(at))?;
    let mut source = source.take(size);
    let mut out = fs::File::create(to)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let n = source.read(&mut buffer)?;
        let bytes = buffer.get(..n).unwrap_or_default();
        if bytes.is_empty() {
            return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect());
        }
        hash.update(bytes);
        out.write_all(bytes)?;
    }
}
