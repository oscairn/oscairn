// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Android app's native library (docs/devices/android.md, #964). `android_main` (android.rs) runs Slint on the
//! activity, opens AAudio as the `android` profile asks, takes MIDI from every input (midi.rs) and lists the CLAP
//! plugins the app may load. The engine is not in it yet: `core/engine` does not build for Android, so the stream
//! plays silence.

pub mod lifecycle;
pub mod midi;
pub mod profile;

#[cfg(target_os = "android")]
mod android;
