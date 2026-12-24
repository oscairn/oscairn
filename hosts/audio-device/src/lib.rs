// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's audio devices on cpal and MIDI ports on midir, which hosts/audio/rust's `cpal_backend` plays.

pub mod core;
mod host;
pub mod midi;

pub use host::{describe, generation, list, open, open_input, pick_channels, pick_frames, Caps, Info, Input, Request, StatsOut, Stream};
