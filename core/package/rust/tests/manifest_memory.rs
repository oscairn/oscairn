// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A manifest of the largest size it may have, filled with the smallest values JSON has, is
// refused while it is read, before it fills memory (#645). Its own test binary, so the process's
// peak memory is this read's: on Linux it is read from /proc and must stay under the 256 MiB the
// cap of one value per four bytes of 16 MiB allows.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_package::manifest::{Manifest, MAX_MANIFEST};

#[test]
fn a_flood_of_small_values_is_refused_while_it_is_read() {
    let head = br#"{"format":"oscairn.package","version":4,"id":"a","name":"a","release":"1","parts":["#;
    let mut flood = Vec::with_capacity(MAX_MANIFEST as usize);
    flood.extend_from_slice(head);
    while flood.len() + 2 + 3 <= MAX_MANIFEST as usize {
        flood.extend_from_slice(b"0,");
    }
    flood.extend_from_slice(b"0]}");
    assert!(flood.len() <= MAX_MANIFEST as usize);
    let error = Manifest::parse(&flood).unwrap_err().to_string();
    assert!(error.contains("JSON value limit exceeded"), "{error}");
    #[cfg(all(target_os = "linux", not(feature = "sanitized")))]
    {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
        let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        assert!(kib < 256 << 10, "peak {kib} KiB");
    }
}
