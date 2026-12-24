// SPDX-License-Identifier: AGPL-3.0-or-later
//! The program oscairn-ui (lib.rs).

// Windows: a desktop program, with no console window of its own.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> Result<(), slint::PlatformError> {
    oscairn_ui::run()
}
