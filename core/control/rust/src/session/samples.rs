// SPDX-License-Identifier: AGPL-3.0-or-later
//! Read-only sample-pack and waveform resolution for `assets::Store::resolve`.
//! The container rules are those of core/plugin-host/src/samples.cpp and the
//! samplepack format it links (CMakeLists.txt's OSCAIRN_SAMPLEPACK_COMMIT).

use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

// samplepack.h: SP_PACK_PAGE, SP_PACK_MAX_BYTES, SP_PACK_MAX_RECORDS, SP_SAMPLE_ID_BYTES.
const PAGE: usize = 4096;
const MAX_PACK: usize = 1 << 30;
const MAX_RECORDS: usize = 1 << 20;
const ID_BYTES: usize = 32;
const PREFIX: usize = 24;
const TRAILER_FIXED: usize = 32;
const TRAILER_ENTRY: usize = 56;
const FOOTER: usize = 32;

// samples.h/docs/waveform.md: the waveform limits and field sizes.
const WF_HEADER: usize = 20;
const WF_BODY: usize = 16;
const WF_BANK: usize = 40;
const WF_MAX_SAMPLES: usize = 1024;
const WF_MAX_BANKS: usize = 1024;
const WF_MAX_BYTES: usize = WF_HEADER + WF_MAX_SAMPLES * ID_BYTES + WF_MAX_BANKS * WF_BANK;
const WF_DOMAIN: &[u8; 19] = b"oscairn-waveform-1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    id: [u8; ID_BYTES],
    offset: u64,
    length: u64,
    preload: u64,
}

fn u16_at(d: &[u8], at: usize) -> u16 {
    d.get(at..).and_then(|s| s.first_chunk::<2>()).map_or(0, |c| u16::from_le_bytes(*c))
}
fn u32_at(d: &[u8], at: usize) -> u32 {
    d.get(at..).and_then(|s| s.first_chunk::<4>()).map_or(0, |c| u32::from_le_bytes(*c))
}
fn u64_at(d: &[u8], at: usize) -> u64 {
    d.get(at..).and_then(|s| s.first_chunk::<8>()).map_or(0, |c| u64::from_le_bytes(*c))
}
fn u8_at(d: &[u8], at: usize) -> u8 {
    d.get(at).copied().unwrap_or(0)
}
fn magic_of(d: &[u8]) -> [u8; 4] {
    d.first_chunk::<4>().copied().unwrap_or([0; 4])
}
fn id_at(d: &[u8], at: usize) -> [u8; ID_BYTES] {
    let mut id = [0; ID_BYTES];
    if let Some(source) = d.get(at..at + ID_BYTES) {
        id.copy_from_slice(source);
    }
    id
}

// samples.cpp:160-164, with the final XOR applied as its callers do.
fn crc32c(d: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in d {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0x82F6_3B78u32 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

// samples.cpp:167-172: bytes 20..24 are zero while checking an entry prefix.
fn entry_crc(d: &[u8], checked: usize) -> Option<u32> {
    if checked > d.len() {
        return None;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for (i, &b) in d.iter().enumerate().take(checked) {
        let b = if (20..24).contains(&i) { 0 } else { b };
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0x82F6_3B78u32 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    Some(!crc)
}

// samplepack.h status names, as samples.cpp:41-50 renders them.
fn status(code: i32) -> String {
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
    let name = if (32..=58).contains(&code) {
        PACK.get((code - 32) as usize).copied().unwrap_or("unknown")
    } else if (64..=82).contains(&code) {
        WAVEFORM.get((code - 64) as usize).copied().unwrap_or("unknown")
    } else {
        "unknown"
    };
    format!("SP_ERR_{name} ({code})")
}

fn hex_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn decode_id(id: &str) -> Option<[u8; ID_BYTES]> {
    if !hex_id(id) {
        return None;
    }
    let mut out = [0; ID_BYTES];
    for (slot, pair) in out.iter_mut().zip(id.as_bytes().chunks_exact(2)) {
        let pair = std::str::from_utf8(pair).ok()?;
        *slot = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

fn hex_id_bytes(id: &[u8; ID_BYTES]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn prefix(d: &[u8]) -> Result<(u16, usize, usize), i32> {
    if d.len() < PREFIX {
        return Err(37); // SP_ERR_BAD_ENTRY
    }
    let length = usize::try_from(u64_at(d, 8)).map_err(|_| 37)?;
    let checked = u32_at(d, 16) as usize;
    if length < PAGE || length % PAGE != 0 || length > d.len() || checked < PREFIX || checked > length {
        return Err(37);
    }
    if entry_crc(d, checked) != Some(u32_at(d, 20)) {
        return Err(36); // SP_ERR_BAD_CHECKSUM
    }
    Ok((u16_at(d, 6), length, checked))
}

fn check_header(data: &[u8]) -> Result<(), i32> {
    if data.len() < PAGE || magic_of(data) != *b"OSPH" {
        return Err(32); // SP_ERR_NOT_PACK
    }
    if u16_at(data, 4) != 1 {
        return Err(33); // SP_ERR_UNSUPPORTED_VERSION
    }
    let (minor, length, checked) = prefix(data)?;
    if length != PAGE || (minor == 0 && checked != PREFIX) {
        return Err(37);
    }
    Ok(())
}

fn check_entry(e: &Entry, previous_end: u64, limit: u64) -> Result<u64, i32> {
    let page = PAGE as u64;
    if !e.offset.is_multiple_of(page)
        || !e.length.is_multiple_of(page)
        || e.length < page
        || !e.preload.is_multiple_of(page)
        || e.preload < page
        || e.preload > e.length
        || e.offset < page
    {
        return Err(40); // SP_ERR_BAD_OFFSET
    }
    if e.offset < previous_end {
        return Err(41); // SP_ERR_OVERLAP
    }
    let end = e.offset.checked_add(e.length).ok_or(40)?;
    if end > limit {
        return Err(40);
    }
    Ok(end)
}

fn trailer_entry(t: &[u8], i: usize) -> Entry {
    let at = TRAILER_FIXED + TRAILER_ENTRY * i;
    Entry {
        id: id_at(t, at),
        offset: u64_at(t, at + 32),
        length: u64_at(t, at + 40),
        preload: u64_at(t, at + 48),
    }
}

fn page_up(value: usize) -> Option<usize> {
    value.checked_add(PAGE - 1).map(|v| v / PAGE * PAGE)
}

// samplepack Pack::open + Pack::index (read.rs:115-214): the committed trailer's live records.
fn pack_index(data: &[u8]) -> Result<Vec<Entry>, i32> {
    check_header(data)?;
    let len = data.len();
    if len > MAX_PACK {
        return Err(35);
    }
    if len == PAGE {
        return Ok(Vec::new());
    }
    if !len.is_multiple_of(PAGE) {
        return Err(34); // SP_ERR_NO_FOOTER
    }
    let foot = data.get(len - FOOTER..).unwrap_or(&[]);
    if magic_of(foot) != *b"OSPF" || crc32c(foot.get(..28).unwrap_or(&[])) != u32_at(foot, 28) {
        return Err(34);
    }
    let trailer_offset = u64_at(foot, 8);
    let trailer_length = u64_at(foot, 16);
    if !trailer_offset.is_multiple_of(PAGE as u64)
        || trailer_offset < PAGE as u64
        || trailer_offset.checked_add(trailer_length) != Some(len as u64)
    {
        return Err(38); // SP_ERR_BAD_FOOTER
    }
    let trailer_offset = usize::try_from(trailer_offset).map_err(|_| 38)?;
    let trailer = data.get(trailer_offset..).unwrap_or(&[]);
    if magic_of(trailer) != *b"OSPI" || u64_at(trailer, 8) != trailer_length {
        return Err(38);
    }
    if u16_at(trailer, 4) != 1 {
        return Err(33);
    }
    let (minor, length, checked) = prefix(trailer)?;
    let count = u32_at(trailer, 24) as usize;
    let need = count.checked_mul(TRAILER_ENTRY).and_then(|v| v.checked_add(TRAILER_FIXED)).ok_or(39)?;
    let fits = need.checked_add(FOOTER).is_some_and(|v| v <= length);
    if count > MAX_RECORDS || !fits || checked < need {
        return Err(39); // SP_ERR_BAD_TRAILER
    }
    if minor == 0
        && (checked != need || page_up(need + FOOTER) != Some(length) || u32_at(trailer, 28) != 0 || u32_at(foot, 4) != 0 || u32_at(foot, 24) != 0)
    {
        return Err(if u32_at(trailer, 28) != 0 || u32_at(foot, 4) != 0 || u32_at(foot, 24) != 0 { 42 } else { 39 });
    }
    let mut previous_end = PAGE as u64;
    let mut entries = Vec::new();
    let mut ids = HashSet::new();
    for i in 0..count {
        let entry = trailer_entry(trailer, i);
        previous_end = check_entry(&entry, previous_end, trailer_offset as u64)?;
        if !ids.insert(entry.id) {
            return Err(47); // SP_ERR_DUPLICATE_ID
        }
        entries.push(entry);
    }
    Ok(entries)
}

#[derive(Clone, Copy, Debug)]
struct KeyBank {
    key_lo: u8,
    key_hi: u8,
    vel_lo: u8,
    vel_hi: u8,
    root: u8,
    transpose: i8,
    loop_mode: u8,
    sample: u16,
    tune: i32,
    level: i32,
    pan: i16,
    start: u32,
    end: u32,
    loop_start: u32,
    loop_end: u32,
}

impl KeyBank {
    // samplepack waveform.rs:121-153: decode the 40 file bytes.
    fn from_bytes(b: &[u8]) -> Self {
        Self {
            key_lo: u8_at(b, 0),
            key_hi: u8_at(b, 1),
            vel_lo: u8_at(b, 2),
            vel_hi: u8_at(b, 3),
            root: u8_at(b, 4),
            transpose: u8_at(b, 5) as i8,
            loop_mode: u8_at(b, 6),
            sample: u16_at(b, 8),
            tune: u32_at(b, 12) as i32,
            level: u32_at(b, 16) as i32,
            pan: u16_at(b, 20) as i16,
            start: u32_at(b, 24),
            end: u32_at(b, 28),
            loop_start: u32_at(b, 32),
            loop_end: u32_at(b, 36),
        }
    }

    // samplepack waveform.rs:186-221: every field rule.
    fn check(&self, samples: usize) -> Result<(), i32> {
        let in_range = self.key_hi <= 127
            && (1..=127).contains(&self.vel_lo)
            && self.vel_hi <= 127
            && self.root <= 127
            && self.transpose != i8::MIN
            && self.loop_mode <= 1
            && (-1_200_000..=1_200_000).contains(&self.tune)
            && (-14_400..=4_800).contains(&self.level)
            && (-10_000..=10_000).contains(&self.pan);
        if !in_range {
            return Err(73); // SP_ERR_WF_RANGE
        }
        if self.key_lo > self.key_hi || self.vel_lo > self.vel_hi {
            return Err(74);
        }
        if self.sample as usize >= samples {
            return Err(75);
        }
        if self.end != 0 && self.end <= self.start {
            return Err(82);
        }
        let loop_ok = if self.loop_mode == 0 {
            self.loop_start == 0 && self.loop_end == 0
        } else {
            self.start <= self.loop_start
                && self.loop_start < self.loop_end
                && (self.end == 0 || self.loop_end <= self.end)
        };
        if loop_ok {
            Ok(())
        } else {
            Err(76)
        }
    }
}

type OrderKey<'a> = (Option<&'a [u8]>, Option<&'a [u8; ID_BYTES]>, Option<&'a [u8]>);

// samplepack waveform.rs:224-231: compare with the sample index replaced by its id.
fn order_key<'a>(bank: &'a [u8], ids: &'a [[u8; ID_BYTES]]) -> OrderKey<'a> {
    (bank.get(..8), ids.get(u16_at(bank, 8) as usize), bank.get(10..))
}

type WaveformParts<'a> = (Vec<[u8; ID_BYTES]>, Vec<&'a [u8]>);

// samplepack waveform.rs:284-321: header, counts and exact file length.
fn waveform_parts(data: &[u8]) -> Result<WaveformParts<'_>, i32> {
    if magic_of(data) != *b"OPWF" {
        return Err(64); // SP_ERR_NOT_WAVEFORM
    }
    if data.len() < WF_HEADER || data.len() > WF_MAX_BYTES {
        return Err(67); // SP_ERR_WF_LENGTH
    }
    if u16_at(data, 4) != 1 {
        return Err(65);
    }
    if u16_at(data, 6) != 0 {
        return Err(66);
    }
    if u32_at(data, 8) as usize != data.len() {
        return Err(68); // SP_ERR_WF_SIZE
    }
    let samples = u16_at(data, 16) as usize;
    let banks = u16_at(data, 18) as usize;
    if !(1..=WF_MAX_SAMPLES).contains(&samples) {
        return Err(70);
    }
    if !(1..=WF_MAX_BANKS).contains(&banks) {
        return Err(71);
    }
    let banks_at = WF_HEADER + samples * ID_BYTES;
    if data.len() != banks_at + banks * WF_BANK {
        return Err(67);
    }
    let ids = data
        .get(WF_HEADER..banks_at)
        .unwrap_or(&[])
        .chunks_exact(ID_BYTES)
        .map(|chunk| id_at(chunk, 0))
        .collect();
    let bank_bytes = data.get(banks_at..).unwrap_or(&[]).chunks_exact(WF_BANK).collect();
    Ok((ids, bank_bytes))
}

// samplepack waveform.rs:243-281: full canonical validation; return the sample ids in file order.
fn waveform_samples(data: &[u8]) -> Result<Vec<String>, i32> {
    let (ids, banks) = waveform_parts(data)?;
    if u32_at(data, 12) != crc32c(data.get(WF_BODY..).unwrap_or(&[])) {
        return Err(69); // SP_ERR_WF_CHECKSUM
    }
    for bank in &banks {
        let key = KeyBank::from_bytes(bank);
        if [7, 10, 11, 22, 23].iter().any(|&at| u8_at(bank, at) != 0) {
            return Err(72); // SP_ERR_WF_RESERVED
        }
        key.check(ids.len())?;
    }
    for (i, id) in ids.iter().enumerate() {
        if ids.get(..i).is_some_and(|previous| previous.contains(id)) {
            return Err(81); // SP_ERR_WF_DUPLICATE_SAMPLE
        }
    }
    for pair in banks.windows(2) {
        if let [a, b] = pair {
            match order_key(a, &ids).cmp(&order_key(b, &ids)) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => return Err(78), // SP_ERR_WF_DUPLICATE_BANK
                std::cmp::Ordering::Greater => return Err(77), // SP_ERR_WF_NOT_SORTED
            }
        }
    }
    let mut used = 0usize;
    for bank in &banks {
        let sample = u16_at(bank, 8) as usize;
        if sample == used {
            used += 1;
        } else if sample > used {
            return Err(79); // SP_ERR_WF_SAMPLE_ORDER
        }
    }
    if used != ids.len() {
        return Err(80); // SP_ERR_WF_UNUSED_SAMPLE
    }
    Ok(ids.iter().map(hex_id_bytes).collect())
}

fn waveform_id(data: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(WF_DOMAIN);
    hash.update(data.get(WF_BODY..).unwrap_or(&[]));
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn sample_pack(root: &Path, id: &str) -> Result<Option<PathBuf>, String> {
    let Some(key) = decode_id(id) else { return Ok(None) };
    let Ok(folder) = std::fs::read_dir(root.join("samples")) else { return Ok(None) };
    let mut files = Vec::new();
    for entry in folder.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("pack-") && name.ends_with(".osp") {
            files.push(entry.path());
        }
    }
    files.sort();
    for file in files {
        let Ok(metadata) = std::fs::metadata(&file) else { continue };
        if metadata.len() > MAX_PACK as u64 {
            return Err(format!("the sample pack {} does not open: {}", file.display(), status(35)));
        }
        let Ok(data) = std::fs::read(&file) else { continue };
        let entries = pack_index(&data)
            .map_err(|code| format!("the sample pack {} does not open: {}", file.display(), status(code)))?;
        if entries.iter().any(|entry| entry.id == key) {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

// samples.cpp:476-498: the installed waveform, checked and its id recomputed on every resolve.
fn installed_waveform(root: &Path, id: &str) -> Result<(PathBuf, Vec<String>), String> {
    let file = root.join("waveforms").join(format!("{id}.owf"));
    if !file.is_file() {
        return Err(format!("waveform {id} is not installed"));
    }
    let refused = |why: String| format!("the installed waveform {id} is refused: {why}");
    let metadata = std::fs::metadata(&file).map_err(|_| refused("it cannot be read".into()))?;
    if metadata.len() > WF_MAX_BYTES as u64 {
        return Err(refused("it is larger than a waveform can be".into()));
    }
    let data = std::fs::read(&file).map_err(|_| refused("it cannot be read".into()))?;
    let samples = waveform_samples(&data)
        .map_err(|code| refused(format!("it is not a valid waveform: {}", status(code))))?;
    if waveform_id(&data) != id {
        return Err(refused("its id is not its name".into()));
    }
    Ok((file, samples))
}

/// assets.cpp:593-609: resolve a content reference through the data folder's installed stores.
pub fn resolve(root: &Path, handler: &str, id: &str) -> Result<String, String> {
    if handler == "sample" {
        return match sample_pack(root, id)? {
            Some(pack) => Ok(pack.to_string_lossy().into_owned()),
            None => Err(format!("sample {id} is not installed")),
        };
    }
    if handler == "waveform" {
        let (file, samples) = installed_waveform(root, id)?;
        for sample in samples {
            if sample_pack(root, &sample)?.is_none() {
                return Err(format!("waveform {id} names sample {sample}, which is not installed"));
            }
        }
        return Ok(file.to_string_lossy().into_owned());
    }
    Err(format!("{handler} {id} is not installed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::assets;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    const A: &str = "1e272d15841dbddadd5503dec6a3ac43020b40c9c0a730cc5cd2f66101301338";
    const WAVE: &str = "9b91a40df0b7933e4ee2240501d9c9bcc1a8711e7cf21759ab303ecb470bffbe";
    // samplepack 0.1.0 at the pinned commit: `pack --window 0` on the four-frame WAV in
    // docs/waveform.md's worked example. Only nonzero runs are listed; the rest is zero padding.
    const PACK_PARTS: &[(usize, &str)] = &[
        (0, "4f53504801"), (9, "10"), (16, "18"), (20, "c280f69d"),
        (4096, "4f53505201"), (4105, "20"), (4112, "88"), (4116, "7b5061ba"),
        (4121, "10"), (4128, "1e272d15841dbddadd5503dec6a3ac43020b40c9c0a730cc5cd2f66101301338b906be95a03c278cbacc60aa0349db9744ac"),
        (4180, "0110"), (4184, "04"), (4193, "04"), (4196, "01"), (4200, "10"),
        (4204, "10"), (4208, "10"), (4228, "10"), (8192, "fff86908"),
        (8197, "031410082041e1fff8dfd6"), (12288, "4f53504901"), (12297, "10"),
        (12304, "58"), (12308, "281ca3b001"),
        (12320, "1e272d15841dbddadd5503dec6a3ac43020b40c9c0a730cc5cd2f66101301338"),
        (12353, "10"), (12361, "20"), (12369, "10"), (16352, "4f535046"),
        (16361, "30"), (16369, "10"), (16380, "a016bb05"),
    ];
    // samplepack `waveform from-wav` on that WAV and pack, independently of this reader.
    const WAVE_BYTES: &str = "4f505746010000005c000000cda76485010001001e272d15841dbddadd5503dec6a3ac43020b40c9c0a730cc5cd2f66101301338007f017f3c0000000000000000000000000000000000000000000000000000000000000000000000";

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Result<Self, String> {
            let path = std::env::temp_dir().join(format!("oscairn-samples-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
            Ok(TestDir(path))
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn real_pack_fixture() -> Result<Vec<u8>, String> {
        let mut out = vec![0; 16384];
        for &(at, hex) in PACK_PARTS {
            let bytes = from_hex(hex)?;
            let Some(dst) = out.get_mut(at..at + bytes.len()) else { return Err("bad pack fixture range".into()) };
            dst.copy_from_slice(&bytes);
        }
        Ok(out)
    }
    fn from_hex(text: &str) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        for pair in text.as_bytes().chunks_exact(2) {
            let pair = std::str::from_utf8(pair).map_err(|e| e.to_string())?;
            out.push(u8::from_str_radix(pair, 16).map_err(|e| e.to_string())?);
        }
        Ok(out)
    }
    fn write(root: &Path, relative: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let file = root.join(relative);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
        Ok(file)
    }

    #[test]
    fn rust_only_store_resolves_installed_content() -> Result<(), String> {
        let root = TestDir::new()?;
        let pack_a = write(&root.0, "samples/pack-000001.osp", &real_pack_fixture()?)?;
        let waveform = write(&root.0, &format!("waveforms/{WAVE}.owf"), &from_hex(WAVE_BYTES)?)?;

        let got = assets::resolve_here_at(&root.0, "", &format!("sample:{A}"), "")?;
        assert_eq!(got, pack_a.to_string_lossy());
        let got = assets::resolve_here_at(&root.0, "", &format!("waveform:{WAVE}"), "")?;
        assert_eq!(got, waveform.to_string_lossy());

        let wrong = assets::resolve_here_at(&root.0, "", &format!("sample:{A}"), &"0".repeat(64));
        assert!(wrong.is_err_and(|e| e.contains("its digest is not its id")));
        std::fs::remove_file(pack_a).map_err(|e| e.to_string())?;
        let missing = assets::resolve_here_at(&root.0, "", &format!("waveform:{WAVE}"), "");
        assert!(missing.is_err_and(|e| e.contains(&format!("names sample {A}, which is not installed"))));
        Ok(())
    }
}
