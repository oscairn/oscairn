// SPDX-License-Identifier: AGPL-3.0-or-later
//! Zip files (the container and packs), read here so that every record of an untrusted file is
//! bounds-checked before it is used: the central directory (with Zip64), each local header
//! against it, stored and deflated data streamed through miniz_oxide with its size and CRC-32
//! checked. Entries must not overlap: one span of data is never two files. From the #24
//! experiment, with data descriptors refused and a writer of stored entries.
use crate::{refused, Error, Result};
use miniz_oxide::inflate::stream::InflateState;
use miniz_oxide::{DataFormat, MZFlush, MZStatus};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const BUFFER: usize = 64 * 1024;
/// The largest central directory read: a million entries with short names fit well within it.
const MAX_DIRECTORY: u64 = 256 << 20;

/// An entry as the central directory gives it.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub directory: bool,
    pub link: bool,
    /// Its declared uncompressed size; reading checks the data has exactly this many bytes.
    pub size: u64,
    compressed: u64,
    method: u16,
    crc: u32,
    offset: u64,
    /// Where the next entry's local header (or the central directory) begins.
    limit: u64,
}

pub struct Zip {
    file: File,
    pub entries: Vec<Entry>,
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, at)
}
#[cfg(windows)]
fn read_at(file: &File, mut buf: &mut [u8], mut at: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_read(buf, at)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => {
                buf = std::mem::take(&mut buf).get_mut(n..).unwrap_or_default();
                at += n as u64;
            }
        }
    }
    Ok(())
}

fn le(b: &[u8], at: usize, n: usize) -> Option<u64> {
    b.get(at..at.checked_add(n)?).map(|s| s.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
}
fn not_zip() -> Error {
    refused("it is not a zip file")
}
fn le16(b: &[u8], at: usize) -> Result<u64> {
    le(b, at, 2).ok_or_else(not_zip)
}
fn le32(b: &[u8], at: usize) -> Result<u64> {
    le(b, at, 4).ok_or_else(not_zip)
}
fn le64(b: &[u8], at: usize) -> Result<u64> {
    le(b, at, 8).ok_or_else(not_zip)
}

pub struct Crc32(u32, [u32; 256]);
impl Crc32 {
    pub fn new() -> Self {
        let mut t = [0u32; 256];
        for (n, slot) in (0u32..).zip(t.iter_mut()) {
            *slot = (0..8).fold(n, |c, _| if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 });
        }
        Crc32(!0, t)
    }
    pub fn update(&mut self, data: &[u8]) {
        let t = &self.1;
        self.0 = data.iter().fold(self.0, |c, &b| t.get(((c ^ u32::from(b)) & 0xFF) as usize).copied().unwrap_or(0) ^ (c >> 8));
    }
    pub fn value(&self) -> u32 {
        !self.0
    }
}

impl Zip {
    /// Reads the central directory: at most `max_entries` entries, each record inside the file.
    pub fn open(path: &Path, max_entries: u64) -> Result<Zip> {
        let file = File::open(path).map_err(|e| Error::io(e, path))?;
        let len = file.metadata().map_err(|e| Error::io(e, path))?.len();
        let read = |at: u64, n: usize| -> Result<Vec<u8>> {
            let mut buf = vec![0u8; n];
            read_at(&file, &mut buf, at).map_err(|_| not_zip())?;
            Ok(buf)
        };
        // The end of central directory record: the last one in the final 64 KiB and 22 bytes.
        let tail_len = len.min(65_535 + 22);
        let tail_at = len - tail_len;
        let tail = read(tail_at, tail_len as usize)?;
        let eocd = tail.windows(4).rposition(|w| w == b"PK\x05\x06").ok_or_else(not_zip)?;
        let rec = tail.get(eocd..).unwrap_or_default();
        let (disk, cd_disk) = (le16(rec, 4)?, le16(rec, 6)?);
        let (mut count, mut cd_size, mut cd_at) = (le16(rec, 10)?, le32(rec, 12)?, le32(rec, 16)?);
        if disk != 0 || cd_disk != 0 || le16(rec, 8)? != count {
            return Err(not_zip());
        }
        if count == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_at == 0xFFFF_FFFF {
            // Zip64: its locator just before the record, pointing at the Zip64 record.
            let eocd_at = tail_at + eocd as u64;
            let loc = read(eocd_at.checked_sub(20).ok_or_else(not_zip)?, 20)?;
            if loc.get(..4) != Some(b"PK\x06\x07") || le32(&loc, 4)? != 0 {
                return Err(not_zip());
            }
            let z = read(le64(&loc, 8)?, 56)?;
            if z.get(..4) != Some(b"PK\x06\x06") || le32(&z, 16)? != 0 || le32(&z, 20)? != 0 || le64(&z, 24)? != le64(&z, 32)? {
                return Err(not_zip());
            }
            (count, cd_size, cd_at) = (le64(&z, 32)?, le64(&z, 40)?, le64(&z, 48)?);
        }
        if count > max_entries {
            return Err(refused("it holds too many entries"));
        }
        if cd_size > MAX_DIRECTORY || cd_at.checked_add(cd_size).is_none_or(|end| end > len) {
            return Err(not_zip());
        }
        let cd = read(cd_at, cd_size as usize)?;
        let mut entries = Vec::with_capacity(count.min(1 << 16) as usize);
        let mut at = 0usize;
        let bad_entry = || refused("an entry cannot be read");
        for _ in 0..count {
            let h = cd.get(at..).unwrap_or_default();
            if h.get(..4) != Some(b"PK\x01\x02") {
                return Err(bad_entry());
            }
            let (n, m, k) = (le16(h, 28)? as usize, le16(h, 30)? as usize, le16(h, 32)? as usize);
            let name = h.get(46..46 + n).ok_or_else(bad_entry)?;
            let extra = h.get(46 + n..46 + n + m).ok_or_else(bad_entry)?;
            let (mut size, mut compressed, mut offset) = (le32(h, 24)?, le32(h, 20)?, le32(h, 42)?);
            // Zip64 extended information: each field the record maxes out, in this order.
            let mut x = 0;
            while let (Some(id), Some(xlen)) = (le(extra, x, 2), le(extra, x + 2, 2)) {
                let field = extra.get(x + 4..x + 4 + xlen as usize).ok_or_else(bad_entry)?;
                if id == 1 {
                    let mut f = 0;
                    for v in [&mut size, &mut compressed, &mut offset] {
                        if *v == 0xFFFF_FFFF {
                            *v = le64(field, f)?;
                            f += 8;
                        }
                    }
                }
                x += 4 + xlen as usize;
            }
            let flags = le16(h, 8)?;
            let attr = le32(h, 38)?;
            let name = String::from_utf8(name.to_vec()).map_err(|_| refused("an entry whose name is not UTF-8"))?;
            // Encrypted (bits 0 and 6), data descriptors (bit 3) or masked headers (bit 13); a split archive.
            if le16(h, 34)? != 0 || flags & 0x2049 != 0 {
                return Err(refused(format!("an encrypted or split entry, or one with a data descriptor: {name}")));
            }
            entries.push(Entry {
                directory: name.ends_with('/') || attr & 0x10 != 0,
                link: (attr >> 16) & 0o170000 == 0o120000,
                size,
                compressed,
                method: le16(h, 10)? as u16,
                crc: le32(h, 16)? as u32,
                offset,
                limit: cd_at,
                name,
            });
            at += 46 + n + m + k;
        }
        // No two entries share data: each local header starts past the previous entry's data.
        let mut order: Vec<usize> = (0..entries.len()).collect();
        order.sort_by_key(|&i| entries.get(i).map_or(0, |e| e.offset));
        let mut next = cd_at;
        for &i in order.iter().rev() {
            let Some(e) = entries.get_mut(i) else { continue };
            if e.offset.checked_add(30).and_then(|v| v.checked_add(e.compressed)).is_none_or(|end| end > next) {
                return Err(refused(format!("entries that overlap: {}", e.name)));
            }
            e.limit = next;
            next = e.offset;
        }
        Ok(Zip { file, entries })
    }

    /// Streams an entry's data to `sink`, checking its size and CRC-32; never more than its size.
    pub fn read(&self, e: &Entry, mut sink: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let fail = || refused(format!("an entry cannot be read: {}", e.name));
        let mut local = [0u8; 30];
        read_at(&self.file, &mut local, e.offset).map_err(|_| fail())?;
        let (n, m) = (le16(&local, 26)?, le16(&local, 28)?);
        let mut name = vec![0u8; n as usize];
        read_at(&self.file, &mut name, e.offset + 30).map_err(|_| fail())?;
        let start = e.offset + 30 + n + m;
        // The local header names the same entry (other readers go by it), and its data ends before the next.
        if local.get(..4) != Some(b"PK\x03\x04") || name != e.name.as_bytes() || start.checked_add(e.compressed).is_none_or(|end| end > e.limit) {
            return Err(fail());
        }
        let (mut crc, mut out_len, mut at) = (Crc32::new(), 0u64, start);
        let end = start + e.compressed;
        let mut input = vec![0u8; BUFFER];
        let mut emit = |data: &[u8]| -> Result<()> {
            out_len += data.len() as u64;
            if out_len > e.size {
                return Err(refused(format!("an entry is not the size it says: {}", e.name)));
            }
            crc.update(data);
            sink(data)
        };
        match e.method {
            0 if e.compressed == e.size => {
                while at < end {
                    let n = (end - at).min(BUFFER as u64) as usize;
                    let buf = input.get_mut(..n).ok_or_else(fail)?;
                    read_at(&self.file, buf, at).map_err(|_| fail())?;
                    emit(buf)?;
                    at += n as u64;
                }
            }
            8 => {
                let mut state = InflateState::new_boxed(DataFormat::Raw);
                let mut output = vec![0u8; BUFFER];
                let (mut have, mut used) = (0usize, 0usize);
                loop {
                    if used == have && at < end {
                        have = (end - at).min(BUFFER as u64) as usize;
                        used = 0;
                        read_at(&self.file, input.get_mut(..have).ok_or_else(fail)?, at).map_err(|_| fail())?;
                        at += have as u64;
                    }
                    // Never Finish: miniz_oxide then wants all the output in one buffer.
                    let r = miniz_oxide::inflate::stream::inflate(&mut state, input.get(used..have).ok_or_else(fail)?, &mut output, MZFlush::None);
                    used += r.bytes_consumed;
                    emit(output.get(..r.bytes_written).ok_or_else(fail)?)?;
                    match r.status {
                        Ok(MZStatus::StreamEnd) => break,
                        Ok(_) if r.bytes_consumed > 0 || r.bytes_written > 0 => {}
                        _ => return Err(fail()),
                    }
                }
            }
            _ => return Err(fail()),
        }
        if out_len != e.size {
            return Err(refused(format!("an entry is not the size it says: {}", e.name)));
        }
        if crc.value() != e.crc {
            return Err(fail());
        }
        Ok(())
    }
}

/// Writes a zip of stored entries, in the order added, dated 1980-01-01, so the same files in the
/// same order make the same bytes. Zip64 records only where a size or offset needs them.
pub struct Writer {
    file: File,
    at: u64,
    // name, size, CRC-32, offset of its local header
    entries: Vec<(String, u64, u32, u64)>,
}

const DOS_DATE: u16 = 0x21; // 1980-01-01
const MAX32: u64 = 0xFFFF_FFFF;

impl Writer {
    /// A new file at `path`, which must not exist.
    pub fn create(path: &Path) -> Result<Writer> {
        let file = File::options().write(true).create_new(true).open(path).map_err(|e| Error::io(e, path))?;
        Ok(Writer { file, at: 0, entries: Vec::new() })
    }

    /// Adds an entry of exactly `size` bytes read from `data`.
    pub fn add(&mut self, name: &str, size: u64, data: &mut impl Read) -> std::io::Result<()> {
        let big = size >= MAX32;
        let mut h = Vec::with_capacity(30 + name.len() + 20);
        h.extend_from_slice(b"PK\x03\x04");
        h.extend_from_slice(&(if big { 45u16 } else { 20 }).to_le_bytes());
        h.extend_from_slice(&0x0800u16.to_le_bytes()); // names are UTF-8
        h.extend_from_slice(&0u16.to_le_bytes()); // stored
        h.extend_from_slice(&0u16.to_le_bytes());
        h.extend_from_slice(&DOS_DATE.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes()); // the CRC-32, written once the data is
        let small = if big { MAX32 as u32 } else { size as u32 };
        h.extend_from_slice(&small.to_le_bytes());
        h.extend_from_slice(&small.to_le_bytes());
        h.extend_from_slice(&(name.len() as u16).to_le_bytes());
        h.extend_from_slice(&(if big { 20u16 } else { 0 }).to_le_bytes());
        h.extend_from_slice(name.as_bytes());
        if big {
            h.extend_from_slice(&1u16.to_le_bytes());
            h.extend_from_slice(&16u16.to_le_bytes());
            h.extend_from_slice(&size.to_le_bytes());
            h.extend_from_slice(&size.to_le_bytes());
        }
        self.file.write_all(&h)?;
        let mut crc = Crc32::new();
        let mut buf = vec![0u8; BUFFER];
        let mut left = size;
        while left > 0 {
            let n = left.min(BUFFER as u64) as usize;
            let chunk = buf.get_mut(..n).unwrap_or_default();
            data.read_exact(chunk)?;
            crc.update(chunk);
            self.file.write_all(chunk)?;
            left -= n as u64;
        }
        let offset = self.at;
        self.file.seek(SeekFrom::Start(offset + 14))?;
        self.file.write_all(&crc.value().to_le_bytes())?;
        self.at += h.len() as u64 + size;
        self.file.seek(SeekFrom::Start(self.at))?;
        self.entries.push((name.to_owned(), size, crc.value(), offset));
        Ok(())
    }

    /// Writes the central directory and closes the file, synced.
    pub fn finish(mut self) -> std::io::Result<()> {
        let cd_at = self.at;
        let mut cd = Vec::new();
        for (name, size, crc, offset) in &self.entries {
            let mut extra = Vec::new();
            if *size >= MAX32 {
                extra.extend_from_slice(&size.to_le_bytes());
                extra.extend_from_slice(&size.to_le_bytes());
            }
            if *offset >= MAX32 {
                extra.extend_from_slice(&offset.to_le_bytes());
            }
            let zip64 = !extra.is_empty();
            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&(0x0300u16 | if zip64 { 45 } else { 20 }).to_le_bytes()); // made by Unix
            cd.extend_from_slice(&(if zip64 { 45u16 } else { 20 }).to_le_bytes());
            cd.extend_from_slice(&0x0800u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&DOS_DATE.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            let small = size.min(&MAX32);
            cd.extend_from_slice(&(*small as u32).to_le_bytes());
            cd.extend_from_slice(&(*small as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&(if zip64 { extra.len() as u16 + 4 } else { 0 }).to_le_bytes());
            cd.extend_from_slice(&[0; 6]); // comment length, disk, internal attributes
            cd.extend_from_slice(&(0o100644u32 << 16).to_le_bytes());
            cd.extend_from_slice(&(*offset.min(&MAX32) as u32).to_le_bytes());
            cd.extend_from_slice(name.as_bytes());
            if zip64 {
                cd.extend_from_slice(&1u16.to_le_bytes());
                cd.extend_from_slice(&(extra.len() as u16).to_le_bytes());
                cd.extend_from_slice(&extra);
            }
        }
        let (count, cd_size) = (self.entries.len() as u64, cd.len() as u64);
        if count >= 0xFFFF || cd_size >= MAX32 || cd_at >= MAX32 {
            let z_at = cd_at + cd_size;
            cd.extend_from_slice(b"PK\x06\x06");
            cd.extend_from_slice(&44u64.to_le_bytes());
            cd.extend_from_slice(&45u16.to_le_bytes());
            cd.extend_from_slice(&45u16.to_le_bytes());
            cd.extend_from_slice(&[0; 8]);
            cd.extend_from_slice(&count.to_le_bytes());
            cd.extend_from_slice(&count.to_le_bytes());
            cd.extend_from_slice(&cd_size.to_le_bytes());
            cd.extend_from_slice(&cd_at.to_le_bytes());
            cd.extend_from_slice(b"PK\x06\x07");
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&z_at.to_le_bytes());
            cd.extend_from_slice(&1u32.to_le_bytes());
        }
        cd.extend_from_slice(b"PK\x05\x06");
        cd.extend_from_slice(&[0; 4]);
        let n16 = count.min(0xFFFF) as u16;
        cd.extend_from_slice(&n16.to_le_bytes());
        cd.extend_from_slice(&n16.to_le_bytes());
        cd.extend_from_slice(&(cd_size.min(MAX32) as u32).to_le_bytes());
        cd.extend_from_slice(&(cd_at.min(MAX32) as u32).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        self.file.write_all(&cd)?;
        self.file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn crc_check_value() {
        let mut c = Crc32::new();
        c.update(b"123456789");
        assert_eq!(c.value(), 0xCBF4_3926);
    }

    #[test]
    fn writes_what_it_reads() {
        let dir = std::env::temp_dir().join(format!("oscairn-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.zip");
        let mut w = Writer::create(&path).unwrap();
        w.add("a/b.txt", 5, &mut &b"hello"[..]).unwrap();
        w.add("empty", 0, &mut &b""[..]).unwrap();
        w.finish().unwrap();
        let z = Zip::open(&path, 10).unwrap();
        let names: Vec<_> = z.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a/b.txt", "empty"]);
        let mut got = Vec::new();
        z.read(z.entries.first().unwrap(), |d| {
            got.extend_from_slice(d);
            Ok(())
        })
        .unwrap();
        assert_eq!(got, b"hello");
        assert!(Zip::open(&path, 1).is_err());
        assert!(Writer::create(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Bytes to write over a file's, each at its offset.
    type Changes<'a> = &'a [(usize, &'a [u8])];

    /// Two stored entries, `a` (3 bytes) and `b` (5), and where each record starts: both local headers, both central ones, the end.
    fn two(dir: &Path) -> (std::path::PathBuf, Vec<u8>, [usize; 5]) {
        let path = dir.join("two.zip");
        let _ = std::fs::remove_file(&path);
        let mut w = Writer::create(&path).unwrap();
        w.add("a", 3, &mut &b"aaa"[..]).unwrap();
        w.add("b", 5, &mut &b"bbbbb"[..]).unwrap();
        w.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        (path, bytes, [0, 34, 70, 117, 164])
    }

    #[test]
    fn records_that_disagree_are_refused() {
        let dir = std::env::temp_dir().join(format!("oscairn-zip-records-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, good, [a, b, cd_a, cd_b, end]) = two(&dir);
        assert!(good[a..].starts_with(b"PK\x03\x04") && good[b..].starts_with(b"PK\x03\x04"));
        assert!(good[cd_a..].starts_with(b"PK\x01\x02") && good[cd_b..].starts_with(b"PK\x01\x02") && good[end..].starts_with(b"PK\x05\x06"));
        // Opens it with these bytes changed and reads every entry whole.
        let read = |changes: Changes| -> Result<()> {
            let mut bytes = good.clone();
            for (at, new) in changes {
                bytes[*at..*at + new.len()].copy_from_slice(new);
            }
            std::fs::write(&path, &bytes).unwrap();
            let z = Zip::open(&path, 10)?;
            z.entries.iter().try_for_each(|e| z.read(e, |_| Ok(())))
        };
        read(&[]).unwrap();
        let max = [0xFFu8; 4];
        // The CRC-32 of `a`'s data read one byte late, so that only where it ends is wrong.
        let mut late = Crc32::new();
        late.update(&good[a + 32..a + 35]);
        let late = late.value().to_le_bytes();
        let cases: [(&str, &str, Changes); 11] = [
            ("two entries over one span of data", "entries that overlap", &[(cd_b + 42, &[0])]),
            ("data running into the next entry", "entries that overlap", &[(cd_a + 20, &[5]), (cd_a + 24, &[5])]),
            ("data running into the directory", "entries that overlap", &[(cd_b + 20, &[60]), (cd_b + 24, &[60])]),
            ("an entry past the end of the file", "entries that overlap", &[(cd_b + 42, &[0xF0, 0xFF, 0xFF, 0x7F])]),
            ("a local header with another name", "an entry cannot be read", &[(b + 30, b"c")]),
            ("no local header there", "an entry cannot be read", &[(b, b"XX")]),
            ("a local extra field pushing the data into the next entry", "an entry cannot be read", &[(a + 28, &[1]), (cd_a + 16, &late)]),
            ("another CRC-32", "an entry cannot be read", &[(cd_a + 16, &[0, 0, 0, 0])]),
            ("a directory outside the file", "not a zip file", &[(end + 16, &[0xF0, 0xFF, 0xFF, 0x7F])]),
            ("more entries than the directory holds", "an entry cannot be read", &[(end + 8, &[3]), (end + 10, &[3])]),
            ("Zip64 values with no Zip64 record", "not a zip file", &[(end + 16, &max)]),
        ];
        for (what, why, changes) in cases {
            let got = read(changes).expect_err(what).to_string();
            assert!(got.contains(why), "{what}: {got}");
        }

        // The same file with Zip64 records: the record at `end`, its locator, then an end record that defers to it.
        let mut big = good[..end].to_vec();
        big.extend_from_slice(b"PK\x06\x06");
        big.extend_from_slice(&44u64.to_le_bytes());
        big.extend_from_slice(&[45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        for v in [2, 2, (end - cd_a) as u64, cd_a as u64] {
            big.extend_from_slice(&v.to_le_bytes());
        }
        big.extend_from_slice(b"PK\x06\x07\0\0\0\0");
        big.extend_from_slice(&(end as u64).to_le_bytes());
        big.extend_from_slice(&1u32.to_le_bytes());
        big.extend_from_slice(b"PK\x05\x06\0\0\0\0\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\0\0");
        let open = |at: usize, new: &[u8]| {
            let mut bytes = big.clone();
            bytes[at..at + new.len()].copy_from_slice(new);
            std::fs::write(&path, &bytes).unwrap();
            Zip::open(&path, 10).map(|z| z.entries.len())
        };
        assert_eq!(open(0, b"P").unwrap(), 2);
        for (what, at, new) in [
            ("no Zip64 record there", end, &b"XX"[..]),
            ("a Zip64 record on another disk", end + 16, &[1]),
            ("a Zip64 record whose two counts differ", end + 24, &[1]),
            ("a Zip64 directory outside the file", end + 48, &[0xFF; 8]),
            ("no Zip64 locator there", end + 56, b"XX"),
            ("a Zip64 locator that points past the file", end + 64, &[0xFF; 8]),
        ] {
            open(at, new).expect_err(what);
        }
        let many = open(end + 24, &[11, 0, 0, 0, 0, 0, 0, 0, 11]).unwrap_err().to_string();
        assert!(many.contains("too many entries"), "{many}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
