// SPDX-License-Identifier: AGPL-3.0-or-later
//! The system's audio devices and MIDI ports through cpal and midir (`hosts/audio-device`).
//! `parse_device_list` and `CpalCaps` are the deleted C++'s conversions, held to its recorded answers.

use crate::buffer_sizes::common_buffer_sizes;
pub use crate::null_backend::AudioCaps;
use crate::null_backend::{AudioSink, MidiPortInfo, MidiReceive, StreamInfo, StreamRequest, StreamStats};
use oscairn_audio_device as device;
pub use oscairn_audio_device::midi::{Input as CpalMidiInput, Output as CpalMidiOutput};
use std::sync::Arc;

/// The system's audio devices.
#[derive(Clone, Copy, Debug, Default)]
pub struct CpalBackend;

impl CpalBackend {
    /// The devices of a direction by name, the default first.
    pub fn list(&self, input: bool) -> Vec<String> {
        device::list(input).into_iter().filter(|name| !name.is_empty()).collect()
    }

    /// What a device offers, asked without playing; `None` if it cannot say (busy, gone).
    pub fn describe(&self, name: &str, input: bool) -> Option<AudioCaps> {
        let c = device::describe(name, input)?;
        let caps = CpalCaps {
            max_channels: c.max_channels,
            default_rate: c.default_rate,
            rate_count: c.rate_count,
            rates: c.rates,
            buffer_min: c.buffer_min,
            buffer_max: c.buffer_max,
        };
        Some(caps.into_caps())
    }

    /// Changes whenever the devices come or go.
    pub fn generation(&self) -> u64 {
        device::generation()
    }

    /// The MIDI ports of a direction.
    pub fn midi_ports(&self, input: bool) -> Vec<MidiPortInfo> {
        device::midi::ports(input).into_iter().map(|(identifier, name)| MidiPortInfo { identifier, name }).collect()
    }

    /// Changes whenever the MIDI ports come or go.
    pub fn midi_generation(&self) -> u64 {
        device::midi::generation()
    }

    /// Whether a port opened is still connected (Linux; elsewhere the system does not tell: true).
    pub fn midi_connected(&self, identifier: &str, input: bool) -> bool {
        device::midi::connected(identifier, input)
    }

    /// `receive` is called on the system's MIDI thread, one message at a time.
    pub fn open_midi_input(&self, identifier: &str, receive: MidiReceive) -> Result<CpalMidiInput, String> {
        device::midi::open_input(identifier, move |_, bytes| receive(bytes))
    }

    pub fn open_midi_output(&self, identifier: &str) -> Result<CpalMidiOutput, String> {
        device::midi::open_output(identifier)
    }

    /// Opens a stream, stopped. A hardware device takes one open at a time: drop its stream before opening it again.
    pub fn open(&self, request: &StreamRequest, sink: Arc<dyn AudioSink>) -> Result<CpalStream, String> {
        let request = device::Request {
            output: &request.output,
            input: &request.input,
            output_channels: request.output_channels,
            input_channels: request.input_channels,
            exact_channels: request.exact_channels,
            rate: request.rate as u32, // saturates; 0, a negative rate and NaN are the device's own
            frames: request.frames,
        };
        let (stream, info) = device::open(&request, Box::new(move |inputs, outputs, frames| sink.process(inputs, outputs, frames)))?;
        let info = StreamInfo {
            output: info.output,
            input: info.input,
            output_channels: info.output_channels,
            input_channels: info.input_channels,
            rate: f64::from(info.rate),
            frames: info.frames,
        };
        Ok(CpalStream { stream, info })
    }
}

/// An open stream (`CpalBackend.cpp`'s `CpalStream`). Dropping it waits for the callback to end.
pub struct CpalStream {
    stream: device::Stream,
    info: StreamInfo,
}

impl CpalStream {
    pub fn info(&self) -> StreamInfo {
        self.info.clone()
    }

    /// Callbacks begin. The returned string is empty on success, like `AudioStream::start`.
    pub fn start(&self) -> String {
        self.stream.start().err().unwrap_or_default()
    }

    pub fn stats(&self) -> StreamStats {
        let s = self.stream.stats();
        StreamStats { callbacks: s.callbacks, xruns: s.xruns, errors: s.errors, latency_ms: s.latency_ns as f64 / 1e6, lost: s.lost != 0 }
    }

    /// The last error the device reported other than an xrun, or "".
    pub fn last_error(&self) -> String {
        self.stream.last_error()
    }
}

/// The buffer `CpalBackend::list` gives the device library
/// (`hosts/audio/CpalBackend.cpp:74`). Larger inputs are cut at the same
/// boundary, as the library's write is bounded by this size.
pub const DEVICE_LIST_BUFFER_BYTES: usize = 64 * 1024;

/// The C table's capability record (`oscairn_audio_device.h`). Rates are
/// unsigned integers in the ABI and become doubles only in `AudioCaps`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpalCaps {
    pub max_channels: u32,
    pub default_rate: u32,
    pub rate_count: u32,
    pub rates: [u32; 16],
    pub buffer_min: u32,
    pub buffer_max: u32,
}

impl CpalCaps {
    /// `CpalBackend::describe` lines 85-90. A hostile `rate_count` is capped
    /// at the array's 16 entries; it can never index past the array.
    pub fn into_caps(self) -> AudioCaps {
        let count = self.rate_count.min(16) as usize;
        AudioCaps {
            channels: self.max_channels,
            rates: self.rates[..count].iter().map(|&rate| f64::from(rate)).collect(),
            buffer_sizes: common_buffer_sizes(self.buffer_min, self.buffer_max),
        }
    }
}

/// Parse the bytes `CpalBackend::list` reads from its NUL-terminated buffer.
/// A non-positive API count returns no names. Otherwise every nonempty line
/// present in the buffer is returned, including a final unterminated line;
/// the API count is not a line limit. Names remain bytes, so invalid UTF-8,
/// carriage returns, and embedded NUL truncation match the C++ string exactly.
pub fn parse_device_list(buffer: &[u8], count: i32) -> Vec<Vec<u8>> {
    if count <= 0 {
        return Vec::new();
    }
    let bounded = &buffer[..buffer.len().min(DEVICE_LIST_BUFFER_BYTES)];
    let end = bounded.iter().position(|&byte| byte == 0).unwrap_or(bounded.len());
    bounded[..end]
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_device_list, CpalCaps};

    #[test]
    fn listing_matches_the_cpp_buffer_rules() {
        assert_eq!(parse_device_list(b"Studio\nHeadphones\n", 2), [b"Studio".to_vec(), b"Headphones".to_vec()]);
        assert_eq!(parse_device_list(b"Studio\n\nHeadphones", 1), [b"Studio".to_vec(), b"Headphones".to_vec()]);
        assert!(parse_device_list(b"Studio\n", 0).is_empty());
        assert!(parse_device_list(b"Studio\n", -1).is_empty());
        assert_eq!(parse_device_list(b"A\0B\n", 1), [b"A".to_vec()]);
        assert_eq!(parse_device_list(b"A\r\n", 1), [b"A\r".to_vec()]);
        assert_eq!(parse_device_list(&[0xff, b'\n'], 1), [vec![0xff]]);
    }

    #[test]
    fn capabilities_cap_rates_and_keep_buffer_rules() {
        let mut raw = CpalCaps {
            max_channels: 8,
            default_rate: 48000,
            rate_count: u32::MAX,
            rates: [44100, 48000, 96000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            buffer_min: 48,
            buffer_max: 600,
        };
        let caps = raw.clone().into_caps();
        assert_eq!(caps.channels, 8);
        assert_eq!(caps.rates.len(), 16);
        assert_eq!(caps.rates[..3], [44100.0, 48000.0, 96000.0]);
        assert_eq!(caps.buffer_sizes, [48, 64, 128, 256, 512, 600]);
        raw.rate_count = 0;
        assert!(raw.into_caps().rates.is_empty());
    }

    #[test]
    fn huge_listing_is_bounded_without_panicking() {
        let mut buffer = vec![b'x'; super::DEVICE_LIST_BUFFER_BYTES + 1];
        buffer.push(b'\n');
        let names = parse_device_list(&buffer, i32::MAX);
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].len(), super::DEVICE_LIST_BUFFER_BYTES);
    }
}
