// SPDX-License-Identifier: AGPL-3.0-or-later
//! The data folder's sound asset store (session/assets.rs) as plugins reach it: oscairn.assets' table for the ones in this
//! process and the answer to a worker's request. Session::use_own_assets gives both. Any thread; the store locks itself.
#![allow(unsafe_code)] // the CLAP host's C table: the plugins' ABI, which it calls past its own thread and argument checks

use crate::session::{asset_store as store, ImportedAsset};
use crate::sys;
use oscairn_clap_host::oscairn_clap_assets;
use oscairn_clap_sys::{oscairn_asset_ref_t, oscairn_sample_location_t};
use oscairn_engine_core::wire::{self, Reader, Writer};
use std::ffi::{c_char, c_void};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};

pub struct Table(pub oscairn_clap_assets);
// SAFETY: functions, and a context no one reads.
unsafe impl Sync for Table {}
static HERE: u8 = 0; // the context: that there is a store at all, and that it is this one
pub static TABLE: Table = Table(oscairn_clap_assets {
    context: (&raw const HERE).cast_mut().cast(),
    resolve: Some(resolve),
    library_root: Some(library_root),
    create: Some(create),
    resolve_sample: Some(resolve_sample),
    items_context: std::ptr::null_mut(),
    items: None, // the session's own (Session::set_assets)
});

/// The `items` call of the CLAP host's asset table for every plugin of the session (oscairn.assets draft 5, RFC 0052): `context` the session's
/// ItemListing. Any thread; what the session's library last published, never the session itself.
#[allow(clippy::unnecessary_cast)] // c_char is u8 on some targets
pub(crate) unsafe extern "C" fn list_items(
    context: *mut c_void,
    type_id: *const c_char,
    max_version: u32,
    out: *mut oscairn_clap_sys::oscairn_item_t,
    capacity: u32,
) -> u32 {
    // SAFETY: the session's listing, never freed (Session::with_layout); the host's checked type, NUL-terminated.
    let (listing, type_id) = unsafe { (&*context.cast_const().cast::<crate::files::library::ItemListing>(), std::ffi::CStr::from_ptr(type_id)) };
    let Some(listed) = type_id.to_str().ok().and_then(|_| listing.listed()) else { return 0 };
    let Ok(found) = crate::session::asset_items_of(&listed.0, &listed.1, &type_id.to_string_lossy(), max_version) else { return 0 };
    let mut n = 0;
    for item in &found.items {
        if n == capacity {
            break;
        }
        let fields = [type_id.to_bytes(), item.id.as_bytes(), item.name.as_bytes(), item.hash.as_bytes(), item.library.as_bytes(), item.path.as_bytes()];
        if fields.iter().any(|f| f.contains(&0)) {
            continue; // does not fit: left out, never cut short
        }
        // SAFETY: the host's buffer of `capacity` items; plain old data, all zeros valid.
        let to = unsafe { &mut *out.add(n as usize) };
        *to = oscairn_clap_sys::oscairn_item_t::default();
        for (slot, f) in [&mut to.type_[..], &mut to.id, &mut to.name, &mut to.sha256, &mut to.library, &mut to.path].into_iter().zip(fields) {
            slot.iter_mut().zip(f).for_each(|(c, &b)| *c = b as c_char); // each fits with its NUL (asset_items_of)
        }
        to.version = item.version;
        n += 1;
    }
    n
}

/// No panic crosses into the caller.
fn guard<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("a panic in the sound asset store".into()))
}

/// # Safety
/// `p` is null or holds `most` bytes, or fewer and a NUL.
#[allow(clippy::unnecessary_cast)] // c_char is u8 on some targets
unsafe fn text(p: *const c_char, most: usize) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the caller's: no byte past the NUL or the most is read.
    let bytes = (0..most).map(|i| unsafe { *p.add(i) } as u8).take_while(|&b| b != 0).collect::<Vec<_>>();
    String::from_utf8_lossy(&bytes).into_owned()
}
fn text_of(field: &[c_char]) -> String {
    // SAFETY: a field of its own length.
    unsafe { text(field.as_ptr(), field.len()) }
}
/// `text` and its NUL into `to`; false when it does not fit.
fn put(to: &mut [c_char], text: &str) -> bool {
    let fits = text.len() < to.len() && !text.contains('\0');
    if fits {
        to.iter_mut().zip(text.bytes().chain([0])).for_each(|(c, b)| *c = b as c_char);
    }
    fits
}
/// # Safety
/// `p` is null or a buffer of `size` bytes, no one else's while it is written.
unsafe fn buffer<'a>(p: *mut c_char, size: u32) -> &'a mut [c_char] {
    // SAFETY: the caller's.
    if p.is_null() { &mut [] } else { unsafe { std::slice::from_raw_parts_mut(p, size as usize) } }
}
/// Whether it went well; why not, in the caller's message, cut to its size.
fn report(result: Result<(), String>, message: &mut [c_char]) -> bool {
    if let Err(e) = &result {
        let room = message.len().saturating_sub(1);
        message.fill(0);
        message.iter_mut().take(room).zip(e.bytes()).for_each(|(c, b)| *c = b as c_char);
    }
    result.is_ok()
}
fn fit(fits: bool, why: &str) -> Result<(), String> {
    if fits { Ok(()) } else { Err(why.into()) }
}

unsafe extern "C" fn resolve(_: *mut c_void, asset: *mut oscairn_asset_ref_t, path: *mut c_char, capacity: u32, message: *mut c_char, size: u32) -> bool {
    // SAFETY: the CLAP host's reference and buffers, checked before it calls.
    let (asset, path, message) = unsafe { (&mut *asset, buffer(path, capacity), buffer(message, size)) };
    let done = guard(|| {
        let (file, sha256) = store::resolve(&text_of(&asset.library), &text_of(&asset.path), &text_of(&asset.sha256))?;
        fit(put(path, &file) && put(&mut asset.sha256, &sha256), "asset path too long")
    });
    report(done, message)
}
unsafe extern "C" fn library_root(_: *mut c_void, library: *const c_char, min_version: *const c_char, path: *mut c_char, capacity: u32) -> bool {
    // SAFETY: as resolve; the minimum version may be null.
    let (library, min_version, path) = unsafe { (text(library, 256), text(min_version, 128), buffer(path, capacity)) };
    guard(|| Ok(store::library_root(&library, &min_version))).ok().flatten().is_some_and(|root| put(path, &root))
}
unsafe extern "C" fn create(_: *mut c_void, file: *const c_char, asset: *mut oscairn_asset_ref_t, message: *mut c_char, size: u32) -> bool {
    // SAFETY: as resolve.
    let (file, asset, message) = unsafe { (text(file, 4096), &mut *asset, buffer(message, size)) };
    let done = guard(|| {
        let made = store::create(&file)?;
        let mut out = oscairn_asset_ref_t::default();
        fit(put(&mut out.library, &made.library) && put(&mut out.path, &made.path) && put(&mut out.sha256, &made.sha256), "asset reference too long")?;
        *asset = out;
        Ok(())
    });
    report(done, message)
}
unsafe extern "C" fn resolve_sample(
    _: *mut c_void,
    asset: *const oscairn_asset_ref_t,
    path: *mut c_char,
    capacity: u32,
    at: *mut oscairn_sample_location_t,
    message: *mut c_char,
    size: u32,
) -> bool {
    // SAFETY: as resolve.
    let (asset, path, at, message) = unsafe { (&*asset, buffer(path, capacity), &mut *at, buffer(message, size)) };
    let done = guard(|| {
        let (name, digest) = (text_of(&asset.path), text_of(&asset.sha256));
        let id = name.strip_prefix("sample:").filter(|id| digest.is_empty() || digest == *id).ok_or_else(|| format!("not a sample reference: {name}"))?;
        let found = store::resolve_sample(id)?;
        fit(put(path, &found.pack.to_string_lossy()), "sample path too long")?;
        *at = oscairn_sample_location_t { offset: found.offset, length: found.length, preload: found.preload };
        Ok(())
    });
    report(done, message)
}

/// A worker's asset request answered (oscairn_engine_core::Answer), `user` the one it runs as.
///
/// # Safety
/// `request` points to `size` readable bytes; `keep` is called with `to` and the reply bytes.
pub unsafe extern "C" fn answer(
    _: *mut c_void,
    user: u32,
    request: *const u8,
    size: usize,
    keep: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    to: *mut c_void,
) {
    // SAFETY: the worker host's request of `size` bytes.
    let request = unsafe { std::slice::from_raw_parts(request, size) }.to_vec();
    let answer = guard(|| reply(request, user)).unwrap_or_else(|e| [&[wire::FAILED][..], e.as_bytes()].concat());
    // SAFETY: the worker host's keep and its own argument.
    unsafe { keep(to, answer.as_ptr(), answer.len()) }
}
fn reply(request: Vec<u8>, user: u32) -> Result<Vec<u8>, String> {
    let mut r = Reader::new(request);
    let mut w = Writer::default();
    w.u8(wire::DONE);
    match r.u8()? {
        wire::LIBRARY_ROOT => {
            let (library, min_version) = (r.str()?, r.str()?);
            w.str(store::library_root(&library, &min_version).unwrap_or_default().as_bytes());
        }
        wire::RESOLVE_SAMPLE => {
            let at = store::resolve_sample(&r.str()?)?;
            w.str(at.pack.to_string_lossy().as_bytes()).u64(at.offset).u64(at.length).u64(at.preload);
        }
        wire::CREATE_ASSET => {
            let (file, name) = made_by_worker(&r.str()?, user)?;
            let ImportedAsset { library, path, sha256 } = store::create_opened(&file, &name)?;
            w.str(library.as_bytes()).str(path.as_bytes()).str(sha256.as_bytes());
        }
        wire::RESOLVE_ASSET => {
            let (library, path, sha256) = (r.str()?, r.str()?, r.str()?);
            let (file, sha256) = store::resolve(&library, &path, &sha256)?;
            w.str(file.as_bytes()).str(sha256.as_bytes());
        }
        _ => return Err("not an asset request".into()),
    }
    Ok(w.0)
}

fn normal(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut out, c| {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
        out
    })
}
/// A file a worker made, opened: a plain one in the temporary folder, reached by no link, so that a worker, less trusted
/// than this process, cannot have a file only this one may read copied into the library. With a `user` it is that user's own:
/// not another worker's, nor one of root's linked in.
#[cfg(unix)]
fn made_by_worker(file: &str, user: u32) -> Result<(std::fs::File, String), String> {
    let asked = normal(Path::new(file));
    let name = asked.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for folder in [std::env::temp_dir(), "/tmp".into()] {
        for base in [Some(normal(&folder)), std::fs::canonicalize(&folder).ok()].into_iter().flatten() {
            let Ok(relative) = asked.strip_prefix(&base) else { continue };
            if relative.as_os_str().is_empty() {
                continue;
            }
            return match sys::open_beneath(&base, relative).and_then(|f| f.metadata().map(|m| (f, m))) {
                Ok((_, about)) if about.is_file() && user != 0 && about.uid() != user => Err(format!("a plugin worker may make assets only of its own files: {file}")),
                Ok((opened, about)) if about.is_file() => Ok((opened, name)),
                _ => Err(format!("a plugin worker may make assets only of plain files (no link, folder or FIFO) in the temporary folder: {file}")),
            };
        }
    }
    Err(format!("a plugin worker may make assets only of files in the temporary folder: {file}"))
}
/// The same on Windows, by where the opened file is, whatever case, short name or link it was asked by. Its workers have no
/// user of their own.
#[cfg(windows)]
fn made_by_worker(file: &str, _user: u32) -> Result<(std::fs::File, String), String> {
    let asked = normal(Path::new(file));
    let name = asked.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let opened = sys::open_beneath(&std::env::temp_dir(), &asked)
        .map_err(|e| format!("a plugin worker may make assets only of plain files it has closed, in the temporary folder: {file}: {e}"))?;
    Ok((opened, name))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// What a worker may have copied: a plain file of the temporary folder, and nothing reached through a link, outside
    /// it, or not a file. A request cut short or of no kind is refused, not a panic.
    #[test]
    fn a_worker_reaches_only_its_temporary_files() {
        let folder = std::env::temp_dir().join(format!("oscairn-worker-asset-test-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("in")).unwrap();
        std::fs::write(folder.join("in/made.wav"), "made").unwrap();
        #[cfg(unix)]
        let outside = {
            std::os::unix::fs::symlink("/etc/hosts", folder.join("file-link")).unwrap();
            std::os::unix::fs::symlink("/etc", folder.join("folder-link")).unwrap();
            "/etc/hosts".to_owned()
        };
        #[cfg(windows)] // a link needs a right there that a user may not have: without it, a name that is not there is refused too
        let outside = {
            let hosts = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32\\drivers\\etc\\hosts");
            let _ = std::os::windows::fs::symlink_file(&hosts, folder.join("file-link"));
            let _ = std::os::windows::fs::symlink_dir(hosts.parent().unwrap(), folder.join("folder-link"));
            hosts.to_string_lossy().into_owned()
        };
        let ask = |name: &str| made_by_worker(&folder.join(name).to_string_lossy(), 0).map(|(_, name)| name);
        assert_eq!(ask("in/made.wav").unwrap(), "made.wav");
        assert_eq!(ask("in/../in/./made.wav").unwrap(), "made.wav");
        for refused in ["in", "file-link", "folder-link/hosts", "missing", "../../../../../../../../etc/hosts"] {
            assert!(ask(refused).is_err(), "{refused}");
        }
        assert!(made_by_worker(&outside, 0).is_err() && made_by_worker("", 0).is_err() && made_by_worker("/tmp", 0).is_err());
        #[cfg(unix)] // A worker with a user of its own (#648): that user's files alone.
        {
            let made = folder.join("in/made.wav").to_string_lossy().into_owned();
            let me = std::fs::metadata(&made).unwrap().uid();
            assert!(made_by_worker(&made, me).is_ok());
            assert!(made_by_worker(&made, me + 1).unwrap_err().contains("only of its own files"));
        }
        // Beside the temporary folder, with its name as a start.
        let beside = format!("{}-beside", std::env::temp_dir().display().to_string().trim_end_matches(std::path::is_separator));
        if std::fs::write(&beside, "theirs").is_ok() {
            let refused = made_by_worker(&beside, 0);
            std::fs::remove_file(&beside).unwrap();
            assert!(refused.is_err());
        }
        #[cfg(windows)]
        {
            assert!(ask("IN/MADE.WAV").is_ok(), "as Windows compares names");
            let writer = std::fs::OpenOptions::new().append(true).open(folder.join("in/made.wav")).unwrap();
            assert!(ask("in/made.wav").is_err(), "still being written");
            drop(writer);
            let (_held, _) = made_by_worker(&folder.join("in/made.wav").to_string_lossy(), 0).unwrap();
            assert!(std::fs::write(folder.join("in/made.wav"), "changed").is_err(), "no one writes it while it is read");
        }
        std::fs::remove_dir_all(&folder).unwrap();

        for request in [vec![], vec![wire::RESOLVE_ASSET, 255, 255, 255, 255], vec![wire::CREATE_ASSET, 3, 0], vec![wire::DONE]] {
            assert!(reply(request, 0).is_err());
        }
    }
}
