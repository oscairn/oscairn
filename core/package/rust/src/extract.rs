// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn's metadata extractors (RFC 0023 step 4), as `oscairn-plugin-scan --extract <extractor>
//! <file>` answers them: one JSON object, `{"identity": <SHA-256 hex>, "fields": {...}}`.
//! The scan helper (core/plugin-scan/rust) runs it, one untrusted file per process.
//! Ported statement by statement from the C++ it replaced, whose answers tests/extract.rs keeps (tests/extract-answers.txt).
//!
//! Untrusted input: every read is bounded by the file's size, every length is checked before it is
//! used, and nothing here panics or writes. Every slice and index goes through `byte` and `span`, which never panic.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The file, read only where asked and never past its end.
struct File_ {
    file: File,
    size: u64,
}

impl File_ {
    fn open(path: &Path) -> Result<File_, String> {
        let file = File::open(path).map_err(|_| "cannot read the file".to_owned())?;
        let size = file.metadata().map_err(|_| "cannot read the file".to_owned())?.len();
        Ok(File_ { file, size })
    }

    fn read(&mut self, at: u64, n: u64) -> Result<Vec<u8>, String> {
        if at > self.size || n > self.size - at {
            return Err("the file ends early".to_owned());
        }
        let mut out = vec![0u8; n as usize];
        self.file.seek(SeekFrom::Start(at)).map_err(|_| "cannot read the file".to_owned())?;
        self.file.read_exact(&mut out).map_err(|_| "cannot read the file".to_owned())?;
        Ok(out)
    }
}

// `at + n` is checked, not wrapped: a length that would wrap is refused.
fn le(s: &[u8], at: usize, n: usize) -> Result<u32, String> {
    if at.checked_add(n).is_none_or(|end| end > s.len()) {
        return Err("the file ends early".to_owned());
    }
    let mut v = 0u32;
    for i in (0..n).rev() {
        v = v << 8 | u32::from(byte(s, at + i));
    }
    Ok(v)
}

fn be(s: &[u8], at: usize, n: usize) -> Result<u32, String> {
    if at.checked_add(n).is_none_or(|end| end > s.len()) {
        return Err("the file ends early".to_owned());
    }
    let mut v = 0u32;
    for i in 0..n {
        v = v << 8 | u32::from(byte(s, at + i));
    }
    Ok(v)
}

/// The byte at `i`, or 0 past the end: every read below is behind its length check, so 0 is never seen.
fn byte(s: &[u8], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

/// `s[from..to]`, or nothing where it would run out of `s`.
fn span(s: &[u8], from: usize, to: usize) -> &[u8] {
    s.get(from..to).unwrap_or_default()
}

/// `s` up to its first NUL.
fn until_nul(s: &[u8]) -> &[u8] {
    span(s, 0, s.iter().position(|&c| c == 0).unwrap_or(s.len()))
}

fn syncsafe(s: &[u8], at: usize) -> Result<u32, String> {
    let v = be(s, at, 4)?;
    Ok((v & 0x7f) | (v >> 1 & 0x3f80) | (v >> 2 & 0x1fc000) | (v >> 3 & 0xfe00000))
}

fn utf8(out: &mut Vec<u8>, c: u32) {
    if c < 0x80 {
        out.push(c as u8);
    } else if c < 0x800 {
        out.push((0xc0 | c >> 6) as u8);
        out.push((0x80 | (c & 63)) as u8);
    } else if c < 0x10000 {
        out.push((0xe0 | c >> 12) as u8);
        out.push((0x80 | (c >> 6 & 63)) as u8);
        out.push((0x80 | (c & 63)) as u8);
    } else {
        out.push((0xf0 | c >> 18) as u8);
        out.push((0x80 | (c >> 12 & 63)) as u8);
        out.push((0x80 | (c >> 6 & 63)) as u8);
        out.push((0x80 | (c & 63)) as u8);
    }
}

fn valid_utf8(s: &[u8]) -> bool {
    std::str::from_utf8(s).is_ok()
}

fn latin1(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for &c in s {
        utf8(&mut out, u32::from(c));
    }
    out
}

fn utf16(s: &[u8], big_endian: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 1 < s.len() {
        let mut c = if big_endian { be(s, i, 2) } else { le(s, i, 2) }.unwrap_or(0);
        if (0xd800..=0xdbff).contains(&c) && i + 3 < s.len() {
            let low = if big_endian { be(s, i + 2, 2) } else { le(s, i + 2, 2) }.unwrap_or(0);
            if (0xdc00..=0xdfff).contains(&low) {
                c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
                i += 2;
            }
        }
        if c == 0 {
            break;
        }
        if !(0xd800..=0xdfff).contains(&c) {
            utf8(&mut out, c);
        }
        i += 2;
    }
    out
}

// Tag text as the library takes it.
fn text(s: &[u8]) -> Vec<u8> {
    let s = until_nul(s);
    let s = if valid_utf8(s) { s.to_vec() } else { latin1(s) };
    let mut s: Vec<u8> = s.into_iter().filter(|&c| c >= 32 && c != 127).collect();
    while s.last() == Some(&b' ') {
        s.pop();
    }
    while s.first() == Some(&b' ') {
        s.remove(0);
    }
    if s.len() > 256 {
        s.truncate(256);
        while s.last().is_some_and(|&c| c & 0xc0 == 0x80) {
            s.pop();
        }
        if s.last().is_some_and(|&c| c >= 0xc0) {
            s.pop();
        }
    }
    s
}

fn quote(s: &[u8]) -> Vec<u8> {
    let mut out = b"\"".to_vec();
    for &c in s {
        if c == b'"' || c == b'\\' {
            out.push(b'\\');
        }
        out.push(c);
    }
    out.push(b'"');
    out
}

#[derive(Default)]
struct Audio {
    identity: String,
    title: Vec<u8>,
    artist: Vec<u8>,
    duration: Option<f64>,
    rate: u32,
    channels: u32,
}

fn wav(f: &mut File_) -> Result<Audio, String> {
    let mut a = Audio::default();
    let mut align = 0u32;
    let mut data: Option<(u64, u64)> = None;
    let mut format = false;
    let large = f.read(0, 4)? == b"RF64";
    let mut data_size = None; // RF64 (past 4 GiB): the ds64 chunk's, for a data chunk whose own size is u32::MAX
    let mut at = 12u64;
    let mut n = 0;
    while at + 8 <= f.size && n < 4096 {
        let c = f.read(at, 8)?;
        let id = span(&c, 0, 4);
        let mut size = u64::from(le(&c, 4, 4)?);
        let body = at + 8;
        if id == b"data" {
            if size == u64::from(u32::MAX) {
                size = data_size.unwrap_or(size).min(f.size - body);
            }
            data = Some((body, std::cmp::min(size, f.size - body)));
        } else if large && id == b"ds64" && size >= 28 {
            let b = f.read(body, 16)?;
            data_size = Some(u64::from(le(&b, 8, 4)?) | (u64::from(le(&b, 12, 4)?) << 32));
        } else if id == b"fmt " && size >= 16 {
            let b = f.read(body, 16)?;
            a.channels = le(&b, 2, 2)?;
            a.rate = le(&b, 4, 4)?;
            align = le(&b, 12, 2)?;
            format = true;
        } else if id == b"LIST" && size >= 4 && size <= u64::from(1u32 << 20) && size <= f.size - body {
            let b = f.read(body, size)?;
            if span(&b, 0, 4) == b"INFO" {
                let mut p = 4usize;
                while p + 8 <= b.len() {
                    let key = span(&b, p, p + 4);
                    let len = le(&b, p + 4, 4)? as usize;
                    if len > b.len() - p - 8 {
                        break;
                    }
                    if key == b"INAM" {
                        a.title = text(span(&b, p + 8, p + 8 + len));
                    }
                    if key == b"IART" {
                        a.artist = text(span(&b, p + 8, p + 8 + len));
                    }
                    p += 8 + len + (len & 1);
                }
            }
        }
        at = body.checked_add(size + (size & 1)).ok_or("the file ends early")?;
        n += 1;
    }
    let Some((start, length)) = data else { return Err("not a WAV file it can read".to_owned()) };
    if !format {
        return Err("not a WAV file it can read".to_owned());
    }
    a.identity = sha256_file(f, start, length)?;
    if align != 0 && a.rate != 0 {
        a.duration = Some((length / u64::from(align)) as f64 / f64::from(a.rate));
    }
    Ok(a)
}

fn aiff(f: &mut File_) -> Result<Audio, String> {
    let mut a = Audio::default();
    let mut frames = 0u32;
    let mut rate = 0f64;
    let mut data: Option<(u64, u64)> = None;
    let mut common = false;
    let mut at = 12u64;
    let mut n = 0;
    while at + 8 <= f.size && n < 4096 {
        let c = f.read(at, 8)?;
        let id = span(&c, 0, 4);
        let size = u64::from(be(&c, 4, 4)?);
        let body = at + 8;
        let held = std::cmp::min(size, f.size - body);
        if id == b"COMM" && size >= 18 {
            let b = f.read(body, 18)?;
            a.channels = be(&b, 0, 2)?;
            frames = be(&b, 2, 4)?;
            let exponent = (be(&b, 8, 2)? & 0x7fff) as i32;
            let mantissa = (u64::from(be(&b, 10, 4)?) << 32) | u64::from(be(&b, 14, 4)?);
            rate = if exponent != 0 {
                mantissa as f64 * 2f64.powi(exponent - 16383 - 63)
            } else {
                0.0
            };
            common = true;
        } else if id == b"SSND" && held >= 8 {
            let offset = be(&f.read(body, 8)?, 0, 4)?;
            if u64::from(offset) <= held - 8 {
                data = Some((body + 8 + u64::from(offset), held - 8 - u64::from(offset)));
            }
        } else if (id == b"NAME" || id == b"AUTH") && size <= 4096 && size <= f.size - body {
            let value = text(&f.read(body, size)?);
            if id == b"NAME" {
                a.title = value;
            } else {
                a.artist = value;
            }
        }
        at = body.checked_add(size + (size & 1)).ok_or("the file ends early")?;
        n += 1;
    }
    let (Some((start, length)), true) = (data, common) else {
        return Err("not an AIFF file it can read".to_owned());
    };
    if (1.0..=10000000.0).contains(&rate) {
        a.rate = rate.round() as u32;
        a.duration = Some(f64::from(frames) / rate);
    }
    a.identity = sha256_file(f, start, length)?;
    Ok(a)
}

// ID3v2 tags at the start; where the audio starts.
fn id3(f: &mut File_, a: &mut Audio) -> Result<u64, String> {
    let mut at = 0u64;
    let mut n = 0;
    while n < 4 && at + 10 <= f.size {
        let h = f.read(at, 10)?;
        if span(&h, 0, 3) != b"ID3" {
            break;
        }
        let version = byte(&h, 3);
        let flags = byte(&h, 5);
        let size = u64::from(syncsafe(&h, 6)?);
        let end = at + 10 + size + if flags & 0x10 != 0 { 10 } else { 0 };
        if end > f.size {
            return Err("an ID3 tag runs past the end of the file".to_owned());
        }
        if (version == 3 || version == 4) && flags & 0x80 == 0 && size <= u64::from(4u32 << 20) {
            let tag = f.read(at + 10, size)?;
            let mut p = 0usize;
            if flags & 0x40 != 0 {
                p = if version == 3 {
                    4 + be(&tag, 0, 4)? as usize
                } else {
                    syncsafe(&tag, 0)? as usize
                };
            }
            while p + 10 <= tag.len() && byte(&tag, p) != 0 {
                let id = span(&tag, p, p + 4);
                let len = if version == 4 {
                    syncsafe(&tag, p + 4)? as usize
                } else {
                    be(&tag, p + 4, 4)? as usize
                };
                if len > tag.len() - p - 10 {
                    break;
                }
                if (id == b"TIT2" || id == b"TPE1") && len >= 1 {
                    let body = span(&tag, p + 11, p + 10 + len);
                    let encoding = byte(&tag, p + 10);
                    let value = if encoding == 0 {
                        latin1(until_nul(body))
                    } else if encoding == 1 && body.len() >= 2 {
                        utf16(span(body, 2, body.len()), byte(body, 0) == 0xfe)
                    } else if encoding == 2 {
                        utf16(body, true)
                    } else {
                        body.to_vec()
                    };
                    let value = text(&value);
                    if id == b"TIT2" {
                        a.title = value;
                    } else {
                        a.artist = value;
                    }
                }
                p += 10 + len;
            }
        }
        at = end;
        n += 1;
    }
    Ok(at)
}

// Tags at the end, which retagging changes. Where the audio ends.
fn trailing_tags(f: &mut File_, from: u64, a: &mut Audio) -> Result<u64, String> {
    let mut end = f.size;
    if end - from >= 128 && f.read(end - 128, 3)? == b"TAG" {
        let t = f.read(end - 128, 128)?;
        if a.title.is_empty() {
            a.title = text(&latin1(until_nul(span(&t, 3, 33))));
        }
        if a.artist.is_empty() {
            a.artist = text(&latin1(until_nul(span(&t, 33, 63))));
        }
        end -= 128;
    }
    if end - from >= 32 && f.read(end - 32, 8)? == b"APETAGEX" {
        let footer = f.read(end - 32, 32)?;
        let size = u64::from(le(&footer, 12, 4)?)
            + if le(&footer, 20, 4)? & 0x80000000 != 0 { 32 } else { 0 };
        if size <= end - from {
            end -= size;
        }
    }
    Ok(end)
}

fn flac(f: &mut File_, at: u64) -> Result<Audio, String> {
    let mut a = Audio::default();
    if f.read(at, 4)? != b"fLaC" {
        return Err("not a FLAC file".to_owned());
    }
    let mut at = at + 4;
    let mut info = false;
    for _ in 0..1024 {
        let h = f.read(at, 4)?;
        let last = byte(&h, 0) & 0x80 != 0;
        let kind = byte(&h, 0) & 0x7f;
        let len = u64::from(be(&h, 1, 3)?);
        if kind == 0 && len >= 34 {
            let b = f.read(at + 4, 34)?;
            a.rate = be(&b, 10, 3)? >> 4;
            a.channels = u32::from((byte(&b, 12) >> 1) & 7) + 1;
            let samples = (u64::from(byte(&b, 13) & 0x0f) << 32) | u64::from(be(&b, 14, 4)?);
            if a.rate != 0 && samples != 0 {
                a.duration = Some(samples as f64 / f64::from(a.rate));
            }
            info = true;
        } else if kind == 4 && len <= u64::from(1u32 << 20) {
            let b = f.read(at + 4, len)?;
            let mut p = 4 + le(&b, 0, 4)? as usize;
            let count = le(&b, p, 4)?;
            p += 4;
            for i in 0..count {
                if i >= 4096 {
                    break;
                }
                let n = le(&b, p, 4)? as usize;
                if n > b.len() - p - 4 {
                    break;
                }
                let entry = span(&b, p + 4, p + 4 + n);
                let eq = entry.iter().position(|&c| c == b'=');
                let key = span(entry, 0, eq.unwrap_or(entry.len())).to_ascii_uppercase();
                if let Some(eq) = eq {
                    if key == b"TITLE" {
                        a.title = text(span(entry, eq + 1, entry.len()));
                    }
                    if key == b"ARTIST" {
                        a.artist = text(span(entry, eq + 1, entry.len()));
                    }
                }
                p += 4 + n;
            }
        }
        at += 4 + len;
        if last {
            break;
        }
    }
    if !info || at > f.size {
        return Err("a FLAC file with no stream information, or cut short".to_owned());
    }
    let mut ignored = Audio::default();
    let end = trailing_tags(f, at, &mut ignored)?;
    a.identity = sha256_file(f, at, end - at)?;
    Ok(a)
}

fn mp3(f: &mut File_, start: u64, mut a: Audio) -> Result<Audio, String> {
    let end = trailing_tags(f, start, &mut a)?;
    if end - start < 4 {
        return Err("not an MP3 file".to_owned());
    }
    let sync = f.read(start, 2)?;
    if byte(&sync, 0) != 0xff || byte(&sync, 1) & 0xe0 != 0xe0 {
        return Err("not an MP3 file".to_owned());
    }
    a.identity = sha256_file(f, start, end - start)?;
    Ok(a)
}

fn audio(path: &Path) -> Result<Vec<u8>, String> {
    let mut f = File_::open(path)?;
    if f.size < 12 {
        return Err("not an audio file it can read".to_owned());
    }
    let head = f.read(0, 12)?;
    let a;
    if (span(&head, 0, 4) == b"RIFF" || span(&head, 0, 4) == b"RF64") && span(&head, 8, 12) == b"WAVE" {
        a = wav(&mut f)?;
    } else if span(&head, 0, 4) == b"FORM" && (span(&head, 8, 12) == b"AIFF" || span(&head, 8, 12) == b"AIFC") {
        a = aiff(&mut f)?;
    } else {
        let mut tags = Audio::default();
        let start = id3(&mut f, &mut tags)?;
        if start + 4 <= f.size && f.read(start, 4)? == b"fLaC" {
            a = flac(&mut f, start)?;
        } else {
            a = mp3(&mut f, start, tags)?;
        }
    }
    let mut fields: Vec<u8> = Vec::new();
    #[allow(unused_mut)]
    let mut add = |fields: &mut Vec<u8>, key: &str, value: Vec<u8>| {
        if !fields.is_empty() {
            fields.push(b',');
        }
        fields.push(b'"');
        fields.extend_from_slice(key.as_bytes());
        fields.extend_from_slice(b"\":");
        fields.extend_from_slice(&value);
    };
    if let Some(duration) = a.duration {
        if duration >= 0.0 && duration.is_finite() {
            add(&mut fields, "duration", format!("{duration:.3}").into_bytes());
        }
    }
    if a.rate != 0 {
        add(&mut fields, "rate", a.rate.to_string().into_bytes());
    }
    if a.channels != 0 {
        add(&mut fields, "channels", a.channels.to_string().into_bytes());
    }
    if !a.title.is_empty() {
        add(&mut fields, "title", quote(&a.title));
    }
    if !a.artist.is_empty() {
        add(&mut fields, "artist", quote(&a.artist));
    }
    let mut out = b"{\"identity\":".to_vec();
    out.extend_from_slice(&quote(a.identity.as_bytes()));
    out.extend_from_slice(b",\"fields\":{");
    out.extend_from_slice(&fields);
    out.extend_from_slice(b"}}\n");
    Ok(out)
}

/// What the extractor `extractor` answers for `file`, or why it cannot read it (RFC 0023 step 4): the
/// JSON object as bytes, since a tag's text is not always UTF-8.
pub fn extract(extractor: &str, file: &Path) -> Result<Vec<u8>, String> {
    if extractor == "audio" {
        audio(file)
    } else {
        Err(format!("no extractor {extractor}"))
    }
}

/// The SHA-256 of `length` bytes from `offset`, lowercase hex.
fn sha256_file(f: &mut File_, offset: u64, length: u64) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    if offset > f.size || length > f.size - offset {
        return Err("the file ends early".to_owned());
    }
    f.file.seek(SeekFrom::Start(offset)).map_err(|_| "cannot read the file".to_owned())?;
    let mut hash = Sha256::new();
    let mut left = length;
    let mut buf = vec![0u8; length.min(1 << 20) as usize];
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        let chunk = buf.get_mut(..n).unwrap_or_default();
        f.file.read_exact(chunk).map_err(|_| "cannot read the file".to_owned())?;
        hash.update(&*chunk);
        left -= n as u64;
    }
    Ok(crate::hex(&hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::utf16;

    #[test]
    fn utf16_tags_are_read_to_their_end() {
        let bytes = |text: &str, big: bool| -> Vec<u8> { text.encode_utf16().flat_map(|u| if big { u.to_be_bytes() } else { u.to_le_bytes() }).collect() };
        for text in ["Hi", "Señor 音", "a\u{1F3B9}b"] {
            for big in [false, true] {
                assert_eq!(utf16(&bytes(text, big), big), text.as_bytes(), "{text}");
            }
        }
        assert_eq!(utf16(&bytes("Hi\0rest", false), false), b"Hi");
        assert_eq!(utf16(&[b'a', 0, 0x3c, 0xd8, b'b', 0, b'c'], false), b"ab", "a lone surrogate and an odd byte are skipped");
    }

    /// A tag cut inside a UTF-8 sequence is Latin-1 text, never a read past its end (#967).
    #[test]
    fn a_tag_cut_inside_a_character_is_latin1() {
        assert_eq!(super::text(b"caf\xc3"), "caf\u{c3}".as_bytes());
        assert_eq!(super::text(b"x\xe2\x82"), "x\u{e2}\u{82}".as_bytes());
        assert_eq!(super::text(b"\xf0\x9f\x8e"), "\u{f0}\u{9f}\u{8e}".as_bytes());
        assert_eq!(super::text("café 音".as_bytes()), "café 音".as_bytes());
    }
}
