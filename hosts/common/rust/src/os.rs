// SPDX-License-Identifier: AGPL-3.0-or-later
//! OS queries needed by DesktopProfile.cpp.

#[cfg(unix)]
mod unix {
    use std::process::Command;

    fn number(program: &str, args: &[&str]) -> Option<u64> {
        let output = Command::new(program).args(args).output().ok()?;
        if !output.status.success() {
            return None;
        }
        std::str::from_utf8(&output.stdout).ok()?.trim().parse().ok()
    }

    pub fn cores() -> i32 {
        // DesktopProfile.cpp:34 uses hardware_concurrency, with zero mapped to one.
        number("getconf", &["_NPROCESSORS_ONLN"]).map_or(1, |count| count.max(1) as i32)
    }

    #[cfg(target_os = "macos")]
    pub fn memory_mib() -> i32 {
        // DesktopProfile.cpp:39 shifts the physical byte count right by 20.
        number("sysctl", &["-n", "hw.memsize"]).map_or(0, |bytes| (bytes >> 20) as i32)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn memory_mib() -> i32 {
        // Linux getconf exposes the same _SC_PHYS_PAGES and _SC_PAGE_SIZE values as sysconf.
        // u64::MAX preserves DesktopProfile.cpp:39's cast of a failed sysconf result to uint64_t.
        let pages = number("getconf", &["_PHYS_PAGES"]).unwrap_or(u64::MAX);
        let page_size = number("getconf", &["PAGE_SIZE"]).unwrap_or(u64::MAX);
        (pages.wrapping_mul(page_size) >> 20) as i32
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // one system call
mod windows {
    pub fn cores() -> i32 {
        std::thread::available_parallelism().map_or(1, |n| n.get() as i32).max(1)
    }

    pub fn memory_mib() -> i32 {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut memory = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: a structure of the size it says.
        if unsafe { GlobalMemoryStatusEx(&mut memory) } == 0 {
            return 0;
        }
        (memory.ullTotalPhys >> 20) as i32
    }
}

#[cfg(not(any(unix, windows)))]
mod fallback {
    pub fn cores() -> i32 {
        1
    }
    pub fn memory_mib() -> i32 {
        0
    }
}

#[cfg(not(any(unix, windows)))]
pub use fallback::*;
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;
