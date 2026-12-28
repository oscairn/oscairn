// SPDX-License-Identifier: AGPL-3.0-or-later
//! The iOS app's Rust (docs/ios.md, #965): the first-party engines linked into it, registered with the CLAP host in one
//! call, the app's lifecycle the Swift shell drives (`app`), and (on iOS) the Swift shell's Audio Units as
//! `oscairn_control::auv3::AudioUnits`.
use clap_sys::entry::clap_plugin_entry;
use std::path::Path;

pub mod app;
#[cfg(target_os = "ios")]
pub mod audio_units;

/// The engines linked into the app: each one's bundle folder, named as its `.clap` is elsewhere, and its entry.
pub static BUILT_IN: [(&str, &clap_plugin_entry); 2] =
    [("oscairn-basic-synth.clap", &oscairn_basic_synth::clap_entry), ("oscairn-modular.clap", &oscairn_modular::clap_entry)];

/// Registers every engine linked into the app, each found by its bundle folder in `plugins` (the app's own, shipped in
/// its bundle with each one's files): one call at startup, before the first scan.
pub fn register_built_in_engines(plugins: &Path) -> Result<(), String> {
    BUILT_IN.iter().try_for_each(|(bundle, entry)| oscairn_clap_host::register_static_entry(&plugins.join(bundle), entry))
}
