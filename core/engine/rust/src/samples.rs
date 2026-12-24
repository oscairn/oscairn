// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The deterministic core of core/plugin-host/src/samples.cpp (RFC 0049, "the C++ goes"): the sample
// id codec (hexId/hex/unhex), the content reference (contentRef), the samplepack status names
// (status), and the pack header/trailer serialization (crc32c/put32/put64/prefix/header/
// trailerLength/trailer). The C++ stays in use; this module is proven byte-for-byte equal to it by
// tests/samples_oracle.cpp (the C++ functions, #included whole) through the differential test below,
// run by the samples-rust ctest. The rest of samples.cpp -- SamplePacks, Waveforms, Mapping, sync,
// writeAt, copyAt, FolderLock, indexOf and readWaveform -- is glue around the OS (mmap, pwrite,
// fsync, flock, filesystem) and the samplepack C API, with no Rust samplepack binding available
// offline, so it stays C++ for now.

// samplepack.h: SP_PACK_PAGE (entry alignment), SP_SAMPLE_ID_BYTES (a sample id's length).
const PAGE: u64 = 4096;
const ID_BYTES: usize = 32;

// samples.cpp:31 hexId -- 64 lowercase hex digits.
pub fn hex_id(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

// samples.cpp:32-38 hex/unhex -- a 32-byte id as 64 lowercase hex digits, and back.
pub fn hex(id: &[u8; ID_BYTES]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in id {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

pub fn unhex(s: &str, id: &mut [u8; ID_BYTES]) {
    let bytes = s.as_bytes();
    for i in 0..ID_BYTES {
        id[i] = u8::from_str_radix(std::str::from_utf8(&bytes[2 * i..2 * i + 2]).unwrap(), 16).unwrap();
    }
}

// samples.cpp:211-217 contentRef -- "<handler>:<64 lowercase hex digits>", handler "sample" or
// "waveform"; its handler and id, or None for any other path.
pub fn content_ref(path: &str) -> Option<(String, String)> {
    let colon = path.find(':')?;
    let handler = &path[..colon];
    let id = &path[colon + 1..];
    (handler == "sample" || handler == "waveform").then(|| (handler.to_string(), id.to_string())).filter(|(_, id)| hex_id(id))
}

// samples.cpp:41-50 status -- the library's status codes by name, for messages people read.
pub fn status(code: i32) -> String {
    const DECODER: [&str; 13] = [
        "OK",
        "INVALID_ARGUMENT",
        "BUFFER_TOO_SMALL",
        "TRUNCATED",
        "BAD_SYNC",
        "RESERVED_VALUE",
        "UNSUPPORTED",
        "HEADER_CRC",
        "BAD_SUBFRAME",
        "BAD_RESIDUAL",
        "OVERRUN",
        "FRAME_CRC",
        "BAD_STREAM",
    ];
    const PACK: [&str; 27] = [
        "NOT_PACK",
        "UNSUPPORTED_VERSION",
        "NO_FOOTER",
        "TOO_LARGE",
        "BAD_CHECKSUM",
        "BAD_ENTRY",
        "BAD_FOOTER",
        "BAD_TRAILER",
        "BAD_OFFSET",
        "OVERLAP",
        "RESERVED_NONZERO",
        "BAD_FORMAT",
        "BAD_LAYOUT",
        "BAD_FRAME_TABLE",
        "BAD_CREDIT",
        "DUPLICATE_ID",
        "NOT_LIVE",
        "MISMATCH",
        "NOT_FOUND",
        "FRAME_MISMATCH",
        "PADDING",
        "WINDOW_MISMATCH",
        "MD5_MISMATCH",
        "ID_MISMATCH",
        "TRAILER_MISMATCH",
        "NOT_RECORD",
        "RECOVER_LIMIT",
    ];
    const WAVEFORM: [&str; 19] = [
        "NOT_WAVEFORM",
        "WF_VERSION",
        "WF_FLAGS",
        "WF_LENGTH",
        "WF_SIZE",
        "WF_CHECKSUM",
        "WF_SAMPLE_COUNT",
        "WF_BANK_COUNT",
        "WF_RESERVED",
        "WF_RANGE",
        "WF_LOW_ABOVE_HIGH",
        "WF_SAMPLE_INDEX",
        "WF_LOOP",
        "WF_NOT_SORTED",
        "WF_DUPLICATE_BANK",
        "WF_SAMPLE_ORDER",
        "WF_UNUSED_SAMPLE",
        "WF_DUPLICATE_SAMPLE",
        "WF_END",
    ];
    let name = if (0..=12).contains(&code) {
        DECODER[code as usize]
    } else if (32..=58).contains(&code) {
        PACK[(code - 32) as usize]
    } else if (64..=82).contains(&code) {
        WAVEFORM[(code - 64) as usize]
    } else {
        "unknown"
    };
    format!("SP_ERR_{name} ({code})")
}

// samples.cpp:160-164 crc32c -- CRC-32C (Castagnoli), reflected, init 0xFFFFFFFF, no final xor.
pub fn crc32c(p: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in p {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0x82F6_3B78u32 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    crc
}

// samples.cpp:165-172 put32/put64/prefix -- the format is little-endian, as every target is.
fn put32(p: &mut [u8], v: u32) {
    p.copy_from_slice(&v.to_le_bytes());
}
fn put64(p: &mut [u8], v: u64) {
    p.copy_from_slice(&v.to_le_bytes());
}
fn prefix(e: &mut [u8], magic: &str, length: u64, checked: u32) {
    e[..4].copy_from_slice(magic.as_bytes());
    e[4] = 1; // major 1
    e[5] = 0; // minor 0
    e[6] = 0;
    e[7] = 0;
    put64(&mut e[8..16], length);
    put32(&mut e[16..20], checked);
    put32(&mut e[20..24], 0);
    let checked_crc = !crc32c(&e[..checked as usize]);
    put32(&mut e[20..24], checked_crc);
}

// samples.cpp:173 header -- an empty pack's header, a page of "OSPH".
pub fn header() -> Vec<u8> {
    let mut h = vec![0u8; PAGE as usize];
    prefix(&mut h, "OSPH", PAGE, 24);
    h
}

// samples.cpp:174 trailerLength -- a trailer's page-aligned length for `count` entries.
pub fn trailer_length(count: usize) -> u64 {
    (32 + 56 * count as u64 + 32).div_ceil(PAGE) * PAGE
}

// samples.cpp:176-190 trailer -- a trailer at `at` listing `entries` (in file order) with its footer.
pub fn trailer(entries: &[([u8; ID_BYTES], u64, u64, u64)], at: u64) -> Vec<u8> {
    let length = trailer_length(entries.len());
    let mut t = vec![0u8; length as usize];
    put32(&mut t[24..28], entries.len() as u32);
    for (i, (id, offset, len, preload)) in entries.iter().enumerate() {
        let e = 32 + 56 * i;
        t[e..e + 32].copy_from_slice(id);
        put64(&mut t[e + 32..e + 40], *offset);
        put64(&mut t[e + 40..e + 48], *len);
        put64(&mut t[e + 48..e + 56], *preload);
    }
    prefix(&mut t, "OSPI", length, (32 + 56 * entries.len()) as u32);
    let f = length as usize - 32;
    t[f..f + 4].copy_from_slice(b"OSPF");
    put64(&mut t[f + 8..f + 16], at);
    put64(&mut t[f + 16..f + 24], length);
    let footer_crc = !crc32c(&t[f..f + 28]);
    put32(&mut t[f + 28..f + 32], footer_crc);
    t
}

#[cfg(test)]
#[path = "../../../test-support/recorded.rs"]
mod recorded;

#[cfg(test)]
mod tests {
    use super::recorded::Recorded;
    use super::*;
    use std::process::{Command, Stdio};

    /// What the C++ answered; it is built and asked only with OSCAIRN_ORACLE set.
    static CPP: Recorded = Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/samples.txt"));

    // The C++ oracle (tests/samples_oracle.cpp) built once from the real samples.cpp, with the
    // samplepack include and library the ctest names in OSCAIRN_SAMPLEPACK_INCLUDE/LIB. Nothing here
    // opens a device; the oracle only runs the file's pure functions.
    fn oracle() -> std::path::PathBuf {
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let include = std::env::var("OSCAIRN_SAMPLEPACK_INCLUDE").expect("OSCAIRN_SAMPLEPACK_INCLUDE, which ctest sets");
        let lib = std::env::var("OSCAIRN_SAMPLEPACK_LIB").expect("OSCAIRN_SAMPLEPACK_LIB, which ctest sets");
        let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), std::path::PathBuf::from);
        std::fs::create_dir_all(&target).unwrap();
        let out = target.join("samples-oracle");
        let source = manifest.join("tests/samples_oracle.cpp");
        let plugin_include = manifest.join("../../plugin-host/include");
        let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
        let built = Command::new(cxx)
            .arg("-std=c++20")
            .arg("-O0")
            .arg("-I")
            .arg(&plugin_include)
            .arg("-I")
            .arg(&include)
            .arg(&source)
            .arg(&lib)
            .arg("-o")
            .arg(&out)
            .output()
            .expect("runs the C++ compiler");
        assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
        out
    }

    fn run_oracle(oracle: &std::path::Path, script: &[u8]) -> String {
        use std::io::Write;
        let mut child = Command::new(oracle).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
        child.stdin.take().unwrap().write_all(script).unwrap();
        let out = child.wait_with_output().expect("waits for the oracle");
        assert!(out.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
    }

    // One input to both sides: the line the oracle reads, and the line the Rust port produces.
    enum Case {
        Id(String),
        Ref(String),
        St(i32),
        Crc(Vec<u8>),
        Hdr,
        Tl(u64),
        Tr(u64, Vec<([u8; ID_BYTES], u64, u64, u64)>),
        Unh(String),
    }

    fn render(case: &Case, script: &mut Vec<u8>) {
        match case {
            Case::Id(s) => {
                script.extend_from_slice(b"ID ");
                script.extend_from_slice(s.as_bytes());
                script.push(b'\n');
            }
            Case::Ref(s) => {
                script.extend_from_slice(b"REF ");
                script.extend_from_slice(s.as_bytes());
                script.push(b'\n');
            }
            Case::St(code) => script.extend_from_slice(format!("ST {code}\n").as_bytes()),
            Case::Crc(bytes) => {
                script.extend_from_slice(b"CRC ");
                for b in bytes {
                    script.extend_from_slice(format!("{b:02x}").as_bytes());
                }
                script.push(b'\n');
            }
            Case::Hdr => script.extend_from_slice(b"HDR\n"),
            Case::Tl(count) => script.extend_from_slice(format!("TL {count}\n").as_bytes()),
            Case::Tr(at, entries) => {
                script.extend_from_slice(format!("TR {at} {}", entries.len()).as_bytes());
                for (id, offset, len, preload) in entries {
                    script.extend_from_slice(format!(" {} {offset} {len} {preload}", hex(id)).as_bytes());
                }
                script.push(b'\n');
            }
            Case::Unh(s) => {
                script.extend_from_slice(b"UNH ");
                script.extend_from_slice(s.as_bytes());
                script.push(b'\n');
            }
        }
    }

    fn hex_bytes(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn eval(case: &Case) -> String {
        match case {
            Case::Id(s) => format!("ID {}", if hex_id(s) { 1 } else { 0 }),
            Case::Ref(s) => match content_ref(s) {
                Some((handler, id)) => format!("REF {handler}|{id}"),
                None => "REF -".to_string(),
            },
            Case::St(code) => format!("ST {}", status(*code)),
            Case::Crc(bytes) => format!("CRC {:08x}", crc32c(bytes)),
            Case::Hdr => format!("HDR {}", hex_bytes(&header())),
            Case::Tl(count) => format!("TL {}", trailer_length(*count as usize)),
            Case::Tr(at, entries) => format!("TR {}", hex_bytes(&trailer(entries, *at))),
            Case::Unh(s) => {
                let mut id = [0u8; ID_BYTES];
                unhex(s, &mut id);
                format!("UNH {}", hex(&id))
            }
        }
    }

    #[test]
    fn differential() {
        // The fixtures the C++ tests of samples.cpp use (sample_store.cpp): the all-zero and all-'a'
        // ids, and the "sample:"/"waveform:" content references.
        let mut cases = vec![
            Case::Id("0".repeat(64)),
            Case::Id("a".repeat(64)),
            Case::Id("0123456789abcdef".repeat(4)),
            Case::Ref(format!("sample:{}", "0".repeat(64))),
            Case::Ref(format!("waveform:{}", "a".repeat(64))),
            Case::Ref(format!("sample:{}", "0123456789abcdef".repeat(4))),
            Case::Unh("0".repeat(64)),
            Case::Unh("a".repeat(64)),
            Case::Unh("0123456789abcdef".repeat(4)),
        ];
        // unhex's edges the oracle survives: uppercase and mixed-case digits (both std::stoi and
        // from_str_radix take them), and every byte value 00..ff once, so the first 32 bytes
        // (00..1f) feed hex's nibble table every index.
        cases.push(Case::Unh("A".repeat(64)));
        cases.push(Case::Unh("0123456789ABCDEF".repeat(4)));
        cases.push(Case::Unh((0..=255u8).map(|b| format!("{b:02x}")).collect()));

        // At least 200 generated hostile inputs: bad lengths, uppercase, non-hex, embedded control
        // characters and NUL, separators, absolute paths, "..", and very long strings.
        let hostile: Vec<String> = vec![
            "".into(),
            "0".into(),
            "00".into(),
            "0".repeat(63),
            "0".repeat(65),
            "g".repeat(64),
            "A".repeat(64),
            format!("{}g", "0".repeat(63)),
            format!("{} ", "0".repeat(63)),
            format!(" \n{}", "0".repeat(63)),
            "sample:".into(),
            "waveform:".into(),
            "sample".into(),
            "waveform".into(),
            "Sample:".into(),
            "WAVEFORM:".into(),
            format!("sample:{}", "0".repeat(63)),
            format!("sample:{}", "0".repeat(65)),
            format!("sample:{}", "g".repeat(64)),
            format!("waveform:{}", "A".repeat(64)),
            "sample:/etc/passwd".into(),
            "waveform:../escape".into(),
            "sample::".into(),
            ":".into(),
            "::".into(),
            format!("sample:{}extra", "0".repeat(64)),
            "sample:0000000000000000000000000000000000000000000000000000000000000000".into(),
            "waveform:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            "sample:\t0".into(),
            "sample: 0".into(),
            "sample:0 ".into(),
            "sample:0\u{1}".into(),
            "sample:0\u{7f}".into(),
        ];
        for h in hostile {
            cases.push(Case::Id(h.clone()));
            cases.push(Case::Ref(h));
        }
        // Deterministic PRNG (xorshift) for generated byte strings and ids.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..220 {
            let len = (next() % 80) as usize;
            let id: String = (0..len).map(|_| char::from(b"0123456789abcdefABCDEFgh:./ \t\x01\x7f"[(next() % 23) as usize])).collect();
            cases.push(Case::Id(id.clone()));
            cases.push(Case::Ref(id));
            let bytes: Vec<u8> = (0..(next() % 64) as usize).map(|_| (next() & 0xff) as u8).collect();
            cases.push(Case::Crc(bytes));
            let valid: String = (0..64).map(|_| char::from(b"0123456789abcdef"[(next() % 16) as usize])).collect();
            cases.push(Case::Unh(valid));
        }
        // Every status code the tables name, and the gaps and out-of-range values around them.
        for code in -1..=83 {
            cases.push(Case::St(code));
        }
        cases.push(Case::St(i32::MIN));
        cases.push(Case::St(i32::MAX));
        // Header, trailer lengths, and trailers over generated entries.
        cases.push(Case::Hdr);
        // The page boundary: 72 entries need exactly one page (32 + 56*72 + 32 = 4096), 73 need two.
        for count in [0u64, 1, 2, 3, 7, 72, 73, 100000] {
            cases.push(Case::Tl(count));
        }
        for _ in 0..220 {
            let count = (next() % 5) as usize;
            let entries: Vec<([u8; ID_BYTES], u64, u64, u64)> = (0..count)
                .map(|_| {
                    let mut id = [0u8; ID_BYTES];
                    for b in id.iter_mut() {
                        *b = (next() & 0xff) as u8;
                    }
                    (id, next(), next(), next())
                })
                .collect();
            cases.push(Case::Tr(next(), entries));
        }

        let mut script = Vec::new();
        for case in &cases {
            render(case, &mut script);
        }
        let out = CPP.text(&script, || run_oracle(&oracle(), &script));
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines.len(), cases.len() + 1, "the oracle printed one line per case");
        for (i, case) in cases.iter().enumerate() {
            assert_eq!(lines[i], eval(case), "case {i} differs");
        }
    }
}
