// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A listing of the largest size a manifest allows, filled with the smallest values JSON has, is
// refused while it is read, before it fills memory (#645). Its own test binary, so the process's
// peak memory is this read's: on Linux it is read from /proc and must stay far under the 2.4 GB the
// same listing took when it was parsed whole.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_package::listing::Listing;
use oscairn_package::manifest::MAX_LISTING;
use oscairn_package::read::MAX_PACKAGE_FILES;

#[test]
fn a_flood_of_small_values_is_refused_while_it_is_read() {
    let head = br#"{"format":"oscairn.part","version":1,"files":["#;
    let one = br#"{"":0},"#;
    let mut flood = Vec::with_capacity(MAX_LISTING as usize);
    flood.extend_from_slice(head);
    while flood.len() + one.len() + 2 <= MAX_LISTING as usize {
        flood.extend_from_slice(one);
    }
    flood.extend_from_slice(b"0]}");
    let error = Listing::parse_within(&flood, MAX_PACKAGE_FILES).unwrap_err().to_string();
    assert!(error.contains("JSON value limit exceeded"), "{error}");
    #[cfg(all(target_os = "linux", not(feature = "sanitized")))]
    {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
        let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        assert!(kib < 512 << 10, "peak {kib} KiB");
    }
}
