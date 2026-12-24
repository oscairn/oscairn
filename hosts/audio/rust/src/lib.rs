// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine shell's pure audio, MIDI and FIFO utilities, ported from `hosts/audio/` in #23 stage 7:
//!
//! - `audio_host`: `AudioEngine.{h,cpp}`, the devices playing the Rust Session (the `host` feature), which
//!   `hosts/engine/rust` runs, with the device's panel, keyboard and input keys (the `roland-fantom0` feature);
//! - `buffer_sizes`: `BufferSizes.h`'s `commonBufferSizes`;
//! - `channel_map`: `ChannelMap.h`'s `ChannelMap` and `AudioConfiguration.h`'s complete options;
//! - `control_loop`: `ControlLoop.h`'s wake-and-tick main-thread loop;
//! - `controller_ports`: `ControllerPorts.{h,cpp}`'s profiles, choices and MIDI ports;
//! - `control_surface`: pure Mackie Control mapping and feedback;
//! - `controller_surfaces`: `ControllerSurfaces.{h,cpp}`'s session and MIDI queue;
//! - `cpal_backend`: `CpalBackend.cpp`'s device list, capabilities and live streams, on `hosts/audio-device` (`host`);
//! - `device_selection`: `DeviceSelection.h`'s device and channel selection rules;
//! - `fifo`: `Fifo.h`'s lock-free single-producer single-consumer slot ring;
//! - `midi_block`: `MidiBlock.h`'s physical MIDI block, with `midiToClap`'s conversion;
//! - `midi_monitor`: the C++ monitor's event display and allocating summary table;
//! - `midi_stream`: `MidiStream.h`'s raw MIDI byte stream splitter;
//! - `null_backend`: `NullBackend.h`'s deterministic audio and MIDI test devices;
//! - `raw_midi`: `RawMidi.h`'s ALSA raw MIDI inputs, for a kernel without the sequencer (the reader and the devices with `host`);
//! - `session_surfaces`: the Rust Session as `controller_surfaces` plays it (`session`);
//! - `preinstalled_folder`: `PreinstalledFolder.h`'s release package folder.
//!
//! `AudioSink::process` and `StreamData::render` allocate nothing and take no locks; ownership
//! handoff is outside the paced callback loop. The audio, MIDI and FIFO paths do not panic on hostile input.
//! `midi_monitor` is presentation/summary logic: its formatting and table allocate, and its CLI mutex is on MIDI input threads.
//! The controller registry and surface queue synchronize their input and control threads; no test opens a
//! device. The C++ headers stay in the engine and are the reference: `tests/` runs the same inputs through
//! both and compares every output.

#[cfg(feature = "session")]
#[macro_use(eprintln)]
extern crate oscairn_control;

#[cfg(feature = "host")]
pub mod audio_host;
pub mod buffer_sizes;
pub mod channel_map;
pub mod control_loop;
pub mod control_surface;
pub mod controller_ports;
pub mod controller_surfaces;
#[cfg(feature = "host")]
pub mod cpal_backend;
pub mod device_selection;
pub mod fifo;
pub mod json;
pub mod midi_block;
pub mod midi_monitor;
pub mod midi_stream;
pub mod null_backend;
pub mod preinstalled_folder;
pub mod profile;
pub mod raw_midi;
#[cfg(feature = "session")]
pub mod session_surfaces;
pub mod web_transport;
