// SPDX-License-Identifier: AGPL-3.0-or-later
//! hosts/common/DesktopProfile.cpp: the computer's own profile, and loading a device's.

use crate::profile::{read_profile, Compute, Install, Platform, Profile};

/// The computer the desktop app runs on (`Profile::desktop`): its cores and memory, every app, no screen.
pub fn desktop_profile() -> Profile {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "android") {
        "android"
    } else {
        "linux"
    };
    let cpu = if cfg!(any(target_arch = "aarch64", target_arch = "arm")) { "arm64" } else { "x86_64" };
    let mut profile = Profile {
        platform: Platform { os: os.into(), cpu: cpu.into(), ..Platform::default() },
        compute: Compute { cores: crate::os::cores(), memory: crate::os::memory_mib(), ..Compute::default() },
        install: Install { method: "desktop".into(), update: "none".into(), user_data: "separate".into(), systems: 1 },
        apps: ["oscairn.performance", "oscairn.library", "oscairn.setlist", "oscairn.recordings", "oscairn.settings"].map(String::from).into(),
        always_available: ["oscairn.performance", "oscairn.library"].map(String::from).into(),
        ..Profile::default()
    };
    profile.base.id = "desktop".into();
    profile.base.name = "This computer".into();
    profile
}

/// A device's profile, built in or a file; "desktop" (or nothing) is the computer's. A controller's is refused: it joins
/// the device's when it is connected.
pub fn load_profile(name_or_file: &str) -> Result<Profile, String> {
    if name_or_file.is_empty() {
        return Ok(desktop_profile());
    }
    let profile = read_profile(name_or_file)?;
    if profile.base.controller() {
        return Err(format!("profile: {} is a controller's profile: it joins the device's when connected", profile.base.id));
    }
    Ok(profile)
}
