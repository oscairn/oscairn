// SPDX-License-Identifier: AGPL-3.0-or-later
//! The data folder's sample packs and waveforms, as core/plugin-host/src/samples.cpp keeps them: found, added from an
//! archive and exported. The formats are the samplepack library's (../../vendor/README.md).

use crate::files::write_atomically_bytes;
use crate::sys::Mapping;
use samplepack::id::SampleId;
use samplepack::pack::{self, IndexEntry, Pack, VerifyScratch, MAX_PACK, PAGE};
use samplepack::waveform::{self, Waveform};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// The library's status codes by name (samplepack.h), for messages people read.
fn status(code: i32) -> String {
    const DECODER: [&str; 13] = [
        "OK", "INVALID_ARGUMENT", "BUFFER_TOO_SMALL", "TRUNCATED", "BAD_SYNC", "RESERVED_VALUE", "UNSUPPORTED", "HEADER_CRC",
        "BAD_SUBFRAME", "BAD_RESIDUAL", "OVERRUN", "FRAME_CRC", "BAD_STREAM",
    ];
    const PACK: [&str; 27] = [
        "NOT_PACK", "UNSUPPORTED_VERSION", "NO_FOOTER", "TOO_LARGE", "BAD_CHECKSUM", "BAD_ENTRY",
        "BAD_FOOTER", "BAD_TRAILER", "BAD_OFFSET", "OVERLAP", "RESERVED_NONZERO", "BAD_FORMAT",
        "BAD_LAYOUT", "BAD_FRAME_TABLE", "BAD_CREDIT", "DUPLICATE_ID", "NOT_LIVE", "MISMATCH",
        "NOT_FOUND", "FRAME_MISMATCH", "PADDING", "WINDOW_MISMATCH", "MD5_MISMATCH", "ID_MISMATCH",
        "TRAILER_MISMATCH", "NOT_RECORD", "RECOVER_LIMIT",
    ];
    const WAVEFORM: [&str; 19] = [
        "NOT_WAVEFORM", "WF_VERSION", "WF_FLAGS", "WF_LENGTH", "WF_SIZE", "WF_CHECKSUM",
        "WF_SAMPLE_COUNT", "WF_BANK_COUNT", "WF_RESERVED", "WF_RANGE", "WF_LOW_ABOVE_HIGH",
        "WF_SAMPLE_INDEX", "WF_LOOP", "WF_NOT_SORTED", "WF_DUPLICATE_BANK", "WF_SAMPLE_ORDER",
        "WF_UNUSED_SAMPLE", "WF_DUPLICATE_SAMPLE", "WF_END",
    ];
    let named = |names: &[&'static str], first: i32| usize::try_from(code - first).ok().and_then(|i| names.get(i).copied());
    let name = named(&WAVEFORM, 64).or_else(|| named(&PACK, 32)).or_else(|| named(&DECODER, 0)).unwrap_or("unknown");
    format!("SP_ERR_{name} ({code})")
}

fn hex_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn decode_id(id: &str) -> Option<SampleId> {
    if !hex_id(id) {
        return None;
    }
    let mut out = [0; 32];
    for (slot, pair) in out.iter_mut().zip(id.as_bytes().chunks_exact(2)) {
        let pair = std::str::from_utf8(pair).ok()?;
        *slot = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

fn hex(id: &SampleId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// `SamplePacks::Location`: a sample's record in the pack that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub pack: PathBuf,
    pub offset: u64,
    pub length: u64,
    pub preload: u64,
}

fn map(file: &Path) -> Result<Mapping, String> {
    Mapping::open(file).map_err(|e| format!("cannot read {}: {e}", file.display()))
}

/// A pack's live records, sorted by id, as its trailer lists them.
fn index_of(pack: &Pack) -> Result<Vec<IndexEntry>, pack::Error> {
    let mut out = vec![IndexEntry::default(); pack.records()];
    pack.index(&mut out)?;
    Ok(out)
}

/// A pack of the folder at its last commit.
#[derive(Clone)]
struct Held {
    path: PathBuf,
    length: u64,
    index: Arc<Vec<IndexEntry>>,
}
impl Held {
    fn read(path: &Path) -> Result<Result<Self, pack::Error>, String> {
        let bytes = map(path)?;
        let index = Pack::open(&bytes).and_then(|p| index_of(&p));
        Ok(index.map(|index| Held { path: path.to_owned(), length: bytes.len() as u64, index: Arc::new(index) }))
    }
}

/// A folder's packs as last read, in the order of their names: the last is the one samples are added to.
struct Packs {
    folder: PathBuf,
    held: Vec<Held>,
}
static PACKS: Mutex<Packs> = Mutex::new(Packs { folder: PathBuf::new(), held: Vec::new() });

/// The turn of a writer: writers in every process, the C++ ones too, take turns on the folder's lock file.
fn take_turn(folder: &Path) -> Result<File, String> {
    let cannot = |e: io::Error| format!("cannot lock {}: {e}", folder.display());
    fs::create_dir_all(folder).map_err(cannot)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(folder.join(".lock")).map_err(cannot)?;
    loop {
        match file.lock() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            done => return done.map(|()| file).map_err(cannot),
        }
    }
}

impl Packs {
    fn find(&self, id: &SampleId) -> Option<Location> {
        self.held.iter().find_map(|p| {
            let e = pack::find(&p.index, id)?;
            Some(Location { pack: p.path.clone(), offset: e.offset, length: e.length, preload: e.preload })
        })
    }

    /// `SamplePacks::refresh`, in this process's turn: the folder's packs, those that changed read again.
    fn refresh(&mut self, folder: &Path) -> Result<(), String> {
        if self.folder != folder {
            *self = Packs { folder: folder.to_owned(), held: Vec::new() };
        }
        let mut files = Vec::new();
        for entry in fs::read_dir(folder).map_err(|e| format!("cannot read {}: {e}", folder.display()))?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".pack-") {
                let _ = fs::remove_file(entry.path()); // a pack being made when a process stopped
            } else if name.starts_with("pack-") && name.ends_with(".osp") {
                files.push(entry.path());
            }
        }
        files.sort();
        let mut fresh = Vec::new();
        for file in files {
            let size = fs::metadata(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?.len();
            if let Some(known) = self.held.iter().find(|p| p.path == file && p.length == size) {
                fresh.push(known.clone());
                continue;
            }
            let read = match Held::read(&file)? {
                Err(pack::Error::NoFooter) => {
                    recover(&file)?;
                    Held::read(&file)?
                }
                read => read,
            };
            fresh.push(read.map_err(|e| format!("the sample pack {} does not open: {}", file.display(), status(e.code())))?);
        }
        self.held = fresh;
        Ok(())
    }

    /// The next pack's file.
    fn next(&self) -> PathBuf {
        let number = |p: &Held| p.path.file_name()?.to_str()?.get(5..11)?.parse::<u32>().ok();
        self.folder.join(format!("pack-{:06}.osp", self.held.iter().filter_map(number).max().unwrap_or(0).saturating_add(1)))
    }

    /// `SamplePacks::create`: a new empty pack, its header alone, made whole under another name and renamed into place.
    fn create(&mut self) -> Result<(), String> {
        let (path, mut header) = (self.next(), [0; PAGE]);
        pack::write_pack_header(&mut header).map_err(|e| status(e.code()))?;
        write_atomically_bytes(&path, &header)?; // beside it as .pack-000001.osp.tmp, which refresh clears
        self.held.push(Held { path, length: PAGE as u64, index: Arc::default() });
        Ok(())
    }

    /// `SamplePacks::commit` (docs/format.md 10.2) on the last pack: the records at the committed length, synced, then a
    /// trailer listing every live record, synced. Only then is the index changed, from what the library reads back.
    fn append(&mut self, records: &[(&Path, IndexEntry)]) -> Result<usize, String> {
        let Some(pack) = self.held.last_mut().filter(|_| !records.is_empty()) else { return Ok(0) };
        let cannot = |e: io::Error| format!("cannot write {}: {e}", pack.path.display());
        let mut out = OpenOptions::new().write(true).open(&pack.path).map_err(cannot)?;
        match write_records(&mut out, pack, records) {
            Ok(held) => *pack = held,
            Err(e) => {
                // Back to the last commit, as recovery would.
                if out.set_len(pack.length).is_ok() {
                    let _ = out.sync_all();
                }
                return Err(e);
            }
        }
        Ok(records.len())
    }
}

/// An append this device was making when it stopped: cut back to its last commit.
fn recover(file: &Path) -> Result<(), String> {
    // The mapping goes before the cut: Windows cuts no mapped file.
    let committed = pack::recover(&map(file)?).map_err(|e| format!("the sample pack {} is damaged, not torn: {}", file.display(), status(e.code())))?;
    let cut = OpenOptions::new().write(true).open(file).and_then(|f| f.set_len(committed as u64).and_then(|()| f.sync_all()));
    cut.map_err(|e| format!("cannot recover {}: {e}", file.display()))
}

fn trailer(entries: &[IndexEntry], at: u64) -> Result<Vec<u8>, pack::Error> {
    let mut out = vec![0; pack::trailer_len(entries.len())?];
    pack::write_trailer(entries, at, &mut out)?;
    Ok(out)
}

fn write_records(out: &mut File, pack: &Held, records: &[(&Path, IndexEntry)]) -> Result<Held, String> {
    let cannot = |e: io::Error| format!("cannot write {}: {e}", pack.path.display());
    let mut at = pack.length;
    out.seek(SeekFrom::Start(at)).map_err(cannot)?;
    let mut live = pack.index.to_vec();
    for (file, e) in records {
        let mut from = File::open(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        from.seek(SeekFrom::Start(e.offset)).map_err(cannot)?;
        if io::copy(&mut from.take(e.length), out).map_err(cannot)? != e.length {
            return Err(format!("cannot read {}: it is shorter than when it was verified", file.display()));
        }
        live.push(IndexEntry { offset: at, ..*e });
        at += e.length;
    }
    out.sync_all().map_err(cannot)?;
    live.sort_by_key(|e| e.offset);
    let refused = |e: pack::Error| format!("the sample pack {} does not open after an append: {}", pack.path.display(), status(e.code()));
    out.write_all(&trailer(&live, at).map_err(refused)?).and_then(|()| out.sync_all()).map_err(cannot)?;
    Held::read(&pack.path)?.map_err(refused)
}

/// `SamplePacks::find`. A sample not seen yet may have been added by another process since, so the folder is read again.
pub fn locate(root: &Path, id: &str) -> Result<Option<Location>, String> {
    let Some(key) = decode_id(id) else { return Ok(None) };
    let folder = root.join("samples");
    if !folder.is_dir() {
        return Ok(None);
    }
    let mut packs = PACKS.lock().unwrap_or_else(PoisonError::into_inner);
    if packs.folder == folder {
        // A committed record never moves; a pack taken away by hand is seen by its size.
        let there = |at: &Location| fs::metadata(&at.pack).is_ok_and(|m| m.len() >= at.offset + at.length);
        if let Some(at) = packs.find(&key).filter(there) {
            return Ok(Some(at));
        }
    }
    let _turn = take_turn(&folder)?;
    packs.refresh(&folder)?;
    Ok(packs.find(&key))
}

/// Full verification of a pack that opens: every record's checksums and ID.
fn verify_all(pack: &Pack, scratch: &mut VerifyScratch) -> Result<(), pack::Error> {
    // Its records and tombstones, for the table it needs; at most one a page.
    let entries = pack.rebuild_index(&mut []).unwrap_or_else(|(_, n)| n);
    pack::verify_pack(pack, scratch, &mut vec![IndexEntry::default(); entries.max(1)]).map(|_| ())
}

/// The one record of an archive's sample, verified: `file` opens as it is (never recovered), holds one live record, which
/// passes full verification, and is named by its id.
fn verified(file: &Path, scratch: &mut VerifyScratch) -> Result<IndexEntry, String> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let refused = |why: String| format!("the sample {name} is refused: {why}");
    let id = name.strip_suffix(".osp").and_then(decode_id).ok_or_else(|| refused("its name is not its id and .osp".into()))?;
    let bytes = map(file)?;
    let pack = Pack::open(&bytes).map_err(|e| refused(format!("it is not a whole sample pack: {}", status(e.code()))))?;
    if pack.records() != 1 {
        return Err(refused(format!("it holds {} samples, not one", pack.records())));
    }
    let failed = |e: pack::Error| refused(format!("it does not pass verification: {}", status(e.code())));
    verify_all(&pack, scratch).map_err(failed)?;
    index_of(&pack).map_err(failed)?.first().copied().filter(|e| e.id == id).ok_or_else(|| refused("its record's id is not its name".into()))
}

/// `SamplePacks::install`: an archive's samples added to the device's packs in the order given, one already here skipped;
/// every file is verified first, or none is kept. How many were added.
pub fn install_samples(root: &Path, files: &[PathBuf]) -> Result<usize, String> {
    let mut scratch = Box::new(VerifyScratch::new());
    let records = files.iter().map(|f| Ok((f.as_path(), verified(f, &mut scratch)?))).collect::<Result<Vec<_>, String>>()?;
    let folder = root.join("samples");
    let mut packs = PACKS.lock().unwrap_or_else(PoisonError::into_inner);
    let _turn = take_turn(&folder)?;
    packs.refresh(&folder)?;
    let (mut added, mut seen) = (0, HashSet::new());
    let mut pending: Vec<(&Path, IndexEntry)> = Vec::new();
    let mut end = packs.held.last().map_or(0, |p| p.length);
    for (file, e) in records {
        if packs.find(&e.id).is_some() || !seen.insert(e.id) {
            continue;
        }
        let fits = packs.held.last().is_some_and(|p| {
            pack::trailer_len(p.index.len() + pending.len() + 1).is_ok_and(|trailer| end + e.length + trailer as u64 <= MAX_PACK as u64)
        });
        if !fits {
            added += packs.append(&pending)?;
            pending.clear();
            packs.create()?;
            end = PAGE as u64;
        }
        pending.push((file, e));
        end += e.length;
    }
    Ok(added + packs.append(&pending)?)
}

/// A whole pack of another folder like this one, of any number of samples (a backup's), moved in as the next pack once every
/// record passes full verification; one that does not is refused, naming it. Whether it held a sample that was not here;
/// when not, it stays where it is.
pub fn adopt_pack(root: &Path, file: &Path) -> Result<bool, String> {
    let refused = |why: String| format!("the sample pack {} is refused: {why}", file.file_name().unwrap_or_default().to_string_lossy());
    let (length, index) = {
        let bytes = map(file)?;
        let pack = Pack::open(&bytes).map_err(|e| refused(format!("it is not a whole sample pack: {}", status(e.code()))))?;
        let failed = |e: pack::Error| refused(format!("it does not pass verification: {}", status(e.code())));
        verify_all(&pack, &mut Box::new(VerifyScratch::new())).map_err(failed)?;
        (bytes.len() as u64, index_of(&pack).map_err(failed)?)
    }; // the mapping goes before the move: Windows moves no mapped file
    let folder = root.join("samples");
    let mut packs = PACKS.lock().unwrap_or_else(PoisonError::into_inner);
    let _turn = take_turn(&folder)?;
    packs.refresh(&folder)?;
    if index.iter().all(|e| packs.find(&e.id).is_some()) {
        return Ok(false);
    }
    let path = packs.next();
    fs::rename(file, &path).map_err(|e| format!("cannot move {} to {}: {e}", file.display(), path.display()))?;
    #[cfg(unix)]
    let _ = File::open(&folder).and_then(|f| f.sync_all());
    packs.held.push(Held { path, length, index: Arc::new(index) });
    Ok(true)
}

/// `SamplePacks::exportSample`: a pack of one record, byte for byte the device's, as the new file `to`.
pub fn export_sample(root: &Path, id: &str, to: &Path) -> Result<(), String> {
    let key = decode_id(id);
    let (Some(key), Some(at)) = (key, locate(root, id)?) else { return Err(format!("sample {id} is not installed")) };
    let bytes = map(&at.pack)?;
    let entry = IndexEntry { id: key, offset: at.offset, length: at.length, preload: at.preload };
    let unread = |e: pack::Error| format!("sample {id} does not read in {}: {}", at.pack.display(), status(e.code()));
    let record = Pack::open(&bytes).and_then(|p| p.record(&entry)).map_err(unread)?;
    let mut header = [0; PAGE];
    pack::write_pack_header(&mut header).map_err(unread)?;
    let end = trailer(&[IndexEntry { offset: PAGE as u64, ..entry }], PAGE as u64 + at.length).map_err(unread)?;
    let written = File::create_new(to).and_then(|mut f| [&header[..], record.bytes(), &end].iter().try_for_each(|b| f.write_all(b)));
    written.map_err(|e| format!("cannot write {}: {e}", to.display()))?;
    match Held::read(to)? {
        Ok(p) if p.index.len() == 1 => Ok(()),
        Ok(_) => Err(format!("the exported sample {} does not open", to.display())),
        Err(e) => Err(format!("the exported sample {} does not open: {}", to.display(), status(e.code()))),
    }
}

/// A waveform file's bytes, checked and its id recomputed by the library, and the ids of its samples; or what is wrong.
fn read_waveform(file: &Path, id: &str) -> Result<(Vec<u8>, Vec<String>), String> {
    let unread = |_| "it cannot be read".to_owned();
    if fs::metadata(file).map_err(unread)?.len() > waveform::MAX_BYTES as u64 {
        return Err("it is larger than a waveform can be".into());
    }
    let bytes = fs::read(file).map_err(unread)?;
    let wave = Waveform::parse(&bytes).map_err(|e| format!("it is not a valid waveform: {}", status(e.code())))?;
    if hex(&wave.id()) != id {
        return Err("its id is not its name".into());
    }
    let samples = wave.samples().iter().map(hex).collect();
    Ok((bytes, samples))
}

/// An archive's waveform, named by its id: its name and bytes.
fn checked_waveform(file: &Path) -> Result<(String, Vec<u8>), String> {
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let id = name.strip_suffix(".owf").filter(|id| hex_id(id)).ok_or_else(|| "its name is not its id and .owf".to_owned());
    match id.and_then(|id| read_waveform(file, id)) {
        Ok((bytes, _)) => Ok((name, bytes)),
        Err(why) => Err(format!("the waveform {name} is refused: {why}")),
    }
}

/// `Waveforms::check`: every one, before any is kept.
pub fn check_waveforms(files: &[PathBuf]) -> Result<(), String> {
    files.iter().try_for_each(|f| checked_waveform(f).map(|_| ()))
}

/// `Waveforms::install`, one already here kept. Read again one at a time, so an archive of thousands is never in memory whole.
pub fn install_waveforms(root: &Path, files: &[PathBuf]) -> Result<(), String> {
    for file in files {
        let (name, bytes) = checked_waveform(file)?;
        let to = root.join("waveforms").join(name);
        if !to.exists() {
            write_atomically_bytes(&to, &bytes)?;
        }
    }
    Ok(())
}

/// `Waveforms::path` and `samples`: the installed waveform, checked and its id recomputed, and the ids of its samples.
pub fn installed_waveform(root: &Path, id: &str) -> Result<(PathBuf, Vec<String>), String> {
    let file = root.join("waveforms").join(format!("{id}.owf"));
    if !file.is_file() {
        return Err(format!("waveform {id} is not installed"));
    }
    let (_, samples) = read_waveform(&file, id).map_err(|why| format!("the installed waveform {id} is refused: {why}"))?;
    Ok((file, samples))
}

/// assets.cpp:593-609: resolve a content reference through the data folder's installed stores.
pub fn resolve(root: &Path, handler: &str, id: &str) -> Result<String, String> {
    if handler == "sample" {
        return match locate(root, id)? {
            Some(at) => Ok(at.pack.to_string_lossy().into_owned()),
            None => Err(format!("sample {id} is not installed")),
        };
    }
    if handler == "waveform" {
        let (file, samples) = installed_waveform(root, id)?;
        for sample in samples {
            if locate(root, &sample)?.is_none() {
                return Err(format!("waveform {id} names sample {sample}, which is not installed"));
            }
        }
        return Ok(file.to_string_lossy().into_owned());
    }
    Err(format!("{handler} {id} is not installed"))
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::session::assets;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    include!("../../tests/common/sample_files.rs");

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Result<Self, String> {
            let path = std::env::temp_dir().join(format!("oscairn-samples-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir_all(&path).map_err(|e| e.to_string())?;
            Ok(TestDir(path))
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(root: &Path, relative: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let file = root.join(relative);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&file, bytes).map_err(|e| e.to_string())?;
        Ok(file)
    }
    /// The packs in a data folder, by name.
    fn packs(root: &Path) -> Vec<String> {
        let names = fs::read_dir(root.join("samples")).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        let mut out: Vec<_> = names.filter(|n| n != ".lock").collect();
        out.sort();
        out
    }

    #[test]
    fn rust_only_store_resolves_installed_content() -> Result<(), String> {
        let root = TestDir::new()?;
        let pack_a = write(&root.0, "samples/pack-000001.osp", &pack_file(PACK_PARTS))?;
        let waveform = write(&root.0, &format!("waveforms/{WAVE}.owf"), &from_hex(WAVE_BYTES))?;

        let got = assets::resolve_here_at(&root.0, "", &format!("sample:{A}"), "")?;
        assert_eq!(Path::new(&got), pack_a);
        let got = assets::resolve_here_at(&root.0, "", &format!("waveform:{WAVE}"), "")?;
        assert_eq!(Path::new(&got), waveform);
        assert_eq!(locate(&root.0, A)?, Some(Location { pack: pack_a.clone(), offset: 4096, length: 8192, preload: 4096 }));

        let wrong = assets::resolve_here_at(&root.0, "", &format!("sample:{A}"), &"0".repeat(64));
        assert!(wrong.is_err_and(|e| e.contains("its digest is not its id")));
        fs::remove_file(pack_a).map_err(|e| e.to_string())?;
        let missing = assets::resolve_here_at(&root.0, "", &format!("waveform:{WAVE}"), "");
        assert!(missing.is_err_and(|e| e.contains(&format!("names sample {A}, which is not installed"))));
        Ok(())
    }

    // An append a stopped process left: cut back to the last commit; what is not a pack is refused and left alone.
    #[test]
    fn a_torn_pack_is_recovered_a_damaged_one_refused() -> Result<(), String> {
        let root = TestDir::new()?;
        let whole = pack_file(PACK_PARTS);
        let torn = [&whole[..], whole.get(4096..11000).unwrap_or_default()].concat();
        let file = write(&root.0, "samples/pack-000001.osp", &torn)?;
        write(&root.0, "samples/.pack-000002.osp", b"half")?;
        assert_eq!(locate(&root.0, A)?.map(|l| l.offset), Some(4096));
        assert!(fs::read(&file).is_ok_and(|b| b == whole), "the pack as last committed");
        assert_eq!(packs(&root.0), ["pack-000001.osp"], "a pack being made is cleared");

        let other = TestDir::new()?;
        let file = write(&other.0, "samples/pack-000001.osp", &[b"X", whole.get(1..).unwrap_or_default()].concat())?;
        assert!(locate(&other.0, A).is_err_and(|e| e.contains("does not open: SP_ERR_NOT_PACK (32)")));
        assert!(fs::metadata(file).is_ok_and(|m| m.len() == whole.len() as u64));
        Ok(())
    }

    #[test]
    fn samples_are_added_once_and_exported_as_they_came() -> Result<(), String> {
        let root = TestDir::new()?;
        let from = |id: &str, bytes: &[u8]| write(&root.0, &format!("in/{id}.osp"), bytes);
        let (a, b) = (from(A, &pack_file(PACK_PARTS))?, from(B, &pack_file(B_PARTS))?);
        assert_eq!(install_samples(&root.0, std::slice::from_ref(&a))?, 1);
        assert_eq!(install_samples(&root.0, &[a, b.clone()])?, 1, "the one here is skipped");
        assert_eq!(packs(&root.0), ["pack-000001.osp"], "both in one pack");
        // Read by the library in full, and by a process that has not seen the folder.
        let pack = root.0.join("samples/pack-000001.osp");
        let bytes = map(&pack)?;
        let count = Pack::open(&bytes).and_then(|p| pack::verify_pack(&p, &mut VerifyScratch::new(), &mut [IndexEntry::default(); 4]));
        assert_eq!(count, Ok(2));
        for (id, parts) in [(A, PACK_PARTS), (B, B_PARTS)] {
            let to = root.0.join(format!("{id}.osp"));
            export_sample(&root.0, id, &to)?;
            assert!(fs::read(&to).is_ok_and(|b| b == pack_file(parts)), "the file it came as");
            assert!(export_sample(&root.0, id, &to).is_err(), "never over a file");
        }

        // One bad file and none is kept: damaged audio, another's name.
        let empty = TestDir::new()?;
        let mut damaged = pack_file(PACK_PARTS);
        damaged.iter_mut().skip(8197).take(1).for_each(|b| *b ^= 1);
        for (id, bytes, why) in [(A, damaged, "it does not pass verification: SP_ERR_"), ("0".repeat(64).as_str(), pack_file(PACK_PARTS), "its record's id is not its name")] {
            let bad = from(id, &bytes)?;
            let refused = install_samples(&empty.0, &[b.clone(), bad]);
            assert!(refused.as_ref().is_err_and(|e| e.contains(&format!("the sample {id}.osp is refused: {why}"))), "{refused:?}");
        }
        assert_eq!(packs(&empty.0), [""; 0]);
        Ok(())
    }

    // A whole pack from another store (a backup's) is moved in as the next pack; one with nothing new stays where it is, one that does
    // not verify is refused, and neither stops the others being found.
    #[test]
    fn a_whole_pack_is_adopted_as_the_next_one() -> Result<(), String> {
        let (root, other) = (TestDir::new()?, TestDir::new()?);
        install_samples(&root.0, &[write(&root.0, &format!("in/{A}.osp"), &pack_file(PACK_PARTS))?])?;
        install_samples(&other.0, &[write(&other.0, &format!("in/{B}.osp"), &pack_file(B_PARTS))?])?;
        let theirs = other.0.join("samples/pack-000001.osp");
        let bytes = fs::read(&theirs).map_err(|e| e.to_string())?;
        let again = write(&other.0, "again.osp", &bytes)?;
        let bad = write(&other.0, "bad.osp", &bytes.iter().enumerate().map(|(i, b)| if i == 8197 { b ^ 1 } else { *b }).collect::<Vec<_>>())?;
        let refused = adopt_pack(&root.0, &bad);
        assert!(refused.as_ref().is_err_and(|e| e.contains("bad.osp is refused: it does not pass verification")) && bad.exists(), "{refused:?}");
        assert!(adopt_pack(&root.0, &theirs)? && !theirs.exists(), "moved in");
        assert_eq!(packs(&root.0), ["pack-000001.osp", "pack-000002.osp"], "as the next one");
        assert!(!adopt_pack(&root.0, &again)? && again.exists(), "one whose samples are all here is not");
        assert!(locate(&root.0, B)?.is_some_and(|l| l.pack.ends_with("pack-000002.osp")), "found at once");
        // And by a process that has not seen the folder.
        let fresh = TestDir::new()?;
        fs::rename(root.0.join("samples"), fresh.0.join("samples")).map_err(|e| e.to_string())?;
        for (id, file) in [(A, "pack-000001.osp"), (B, "pack-000002.osp")] {
            assert!(locate(&fresh.0, id)?.is_some_and(|l| l.pack.ends_with(file)), "every sample is found");
        }
        Ok(())
    }

    #[test]
    fn a_waveform_is_checked_before_it_is_kept() -> Result<(), String> {
        let root = TestDir::new()?;
        let good = write(&root.0, &format!("in/{WAVE}.owf"), &from_hex(WAVE_BYTES))?;
        install_waveforms(&root.0, std::slice::from_ref(&good))?;
        assert_eq!(installed_waveform(&root.0, WAVE)?.1, [A]);
        let renamed = write(&root.0, &format!("in/{A}.owf"), &from_hex(WAVE_BYTES))?;
        assert!(check_waveforms(&[good, renamed]).is_err_and(|e| e == format!("the waveform {A}.owf is refused: its id is not its name")));
        let cut = write(&root.0, &format!("in/{B}.owf"), b"OPWF")?;
        assert!(check_waveforms(&[cut]).is_err_and(|e| e.contains("it is not a valid waveform: SP_ERR_WF_LENGTH (67)")));
        Ok(())
    }

    // A process stopped in the middle of an append, after its records or after half its trailer: the earlier records stay whole, its own are cut
    // away at the next start, and the sample installs afterwards.
    #[test]
    fn an_append_stopped_after_its_records_or_half_its_trailer_is_cut_back_and_installs_afterwards() -> Result<(), String> {
        for point in ["records", "trailer"] {
            let root = TestDir::new()?;
            let (a, b) = (write(&root.0, &format!("in/{A}.osp"), &pack_file(PACK_PARTS))?, write(&root.0, &format!("in/{B}.osp"), &pack_file(B_PARTS))?);
            install_samples(&root.0, std::slice::from_ref(&a))?;
            let file = root.0.join("samples/pack-000001.osp");
            let before = fs::read(&file).map_err(|e| e.to_string())?;
            install_samples(&root.0, std::slice::from_ref(&b))?;
            let after = fs::read(&file).map_err(|e| e.to_string())?;
            let trailer = pack::trailer_len(2).map_err(|e| status(e.code()))?;
            assert!(after.len() > before.len() + trailer, "the append wrote its records and a trailer");
            // What SIGKILL leaves, in a folder no process has read yet.
            let killed = TestDir::new()?;
            let torn = after.len() - if point == "records" { trailer } else { trailer / 2 };
            let torn_file = write(&killed.0, "samples/pack-000001.osp", &after[..torn])?;
            assert!(torn_file.metadata().is_ok_and(|m| m.len() as usize > before.len()), "it left a torn tail after its {point}");
            assert_eq!(locate(&killed.0, B)?, None, "the killed append's sample is not there after its {point}");
            assert!(locate(&killed.0, A)?.is_some(), "the earlier records are whole");
            assert!(fs::read(&torn_file).is_ok_and(|b| b == before), "the torn tail is cut back to the last commit");
            let b = write(&killed.0, &format!("in/{B}.osp"), &pack_file(B_PARTS))?;
            assert_eq!(install_samples(&killed.0, &[b])?, 1, "and the sample installs after that");
            assert!(locate(&killed.0, B)?.is_some());
        }
        Ok(())
    }

    #[test]
    fn a_waveform_installs_once_and_one_failing_its_check_inside_is_refused() -> Result<(), String> {
        let root = TestDir::new()?;
        let good = write(&root.0, &format!("in/{WAVE}.owf"), &from_hex(WAVE_BYTES))?;
        install_waveforms(&root.0, std::slice::from_ref(&good))?;
        let kept = root.0.join(format!("waveforms/{WAVE}.owf"));
        fs::write(&kept, b"already here").map_err(|e| e.to_string())?;
        install_waveforms(&root.0, std::slice::from_ref(&good))?;
        assert_eq!(fs::read(&kept).map_err(|e| e.to_string())?, b"already here", "a second install adds nothing");
        let mut bytes = from_hex(WAVE_BYTES);
        bytes[22] = 0x7f;
        let broken = write(&root.0, &format!("in2/{WAVE}.owf"), &bytes)?;
        let refused = check_waveforms(&[broken]);
        assert!(refused.as_ref().is_err_and(|e| e.contains("not a valid waveform")), "{refused:?}");
        Ok(())
    }
}
