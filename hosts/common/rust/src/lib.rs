// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the engine and the app share (hosts/common), ported from C++ in #23 stage 7.
//!
//! The controllers' side of Profile.cpp (matching ports, `controllerProfiles`, `controlGroups`), `readProfileChoices` and
//! `configurationFolder` are in hosts/audio/rust (`profile`, `controller_ports`), whose ControllerPorts uses them.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::unreachable, clippy::todo)]

#[macro_use(eprintln)]
extern crate oscairn_control;

mod os;

pub mod app_manifest;
pub mod desktop_profile;
pub mod executable;
pub mod json;
pub mod profile;
pub mod session_setup;
