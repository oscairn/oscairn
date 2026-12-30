// SPDX-License-Identifier: AGPL-3.0-or-later
//! `hosts/audio/ChannelMap.h` and the `AudioConfiguration` channel rules it uses.

/// `Graph::maxAudioChannels` (`core/engine/include/oscairn/graph.h`): the most channels either direction.
pub const MAX_AUDIO_CHANNELS: u32 = 256;

/// The graph input port of the computer's USB audio (`--usb-audio`), beside the device's own inputs, which are port 0.
pub const USB_PORT: u32 = 1;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

/// Why a channel list or audio configuration is refused (`AudioConfiguration::parseChannels` and `validate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// Empty or incomplete channel list (an empty string, or a trailing comma), from `parseChannels`.
    EmptyOrIncomplete,
    /// A channel that is not a decimal index 0..=255, or a duplicate, from `parseChannels` and `validate`.
    InvalidOrDuplicateChannel,
    /// `validate`: the output list is empty.
    NoOutputs,
    /// `validate`: custom outputs without explicit selection.
    CustomOutputsWithoutExplicit,
    /// `validate`: a channel is at or beyond `deviceChannels`.
    ChannelBeyondDevice,
    /// An option or validation error with the C++ header's message.
    Invalid(&'static str),
}

impl ConfigError {
    /// The corresponding `std::invalid_argument` message where the header has one.
    pub fn message(self) -> &'static str {
        match self {
            ConfigError::EmptyOrIncomplete => "Empty or incomplete audio channel list (use none to disable inputs)",
            ConfigError::InvalidOrDuplicateChannel => "Invalid or duplicate device channel",
            ConfigError::NoOutputs => "Audio device needs at least one output",
            ConfigError::CustomOutputsWithoutExplicit => "Custom outputs require explicit selection",
            ConfigError::ChannelBeyondDevice => "A mapped channel is beyond --device-channels",
            ConfigError::Invalid(message) => message,
        }
    }
}

/// `hosts/audio/AudioConfiguration.h`'s audio, panel, keyboard and profile options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioConfiguration {
    pub input_device: String,
    pub output_device: String,
    pub inputs: Vec<u32>,
    pub explicit_inputs: bool,
    pub explicit_no_inputs: bool,
    pub outputs: Vec<u32>,
    pub explicit_outputs: bool,
    pub buffer_frames: u32,
    pub device_channels: u32,
    pub sample_rate: u32,
    pub panel_device: String,
    pub panel_map: String,
    pub keyboard_device: String,
    pub keyboard_local_off: bool,
    pub input_keys: String,
    pub input_key_map: BTreeMap<u16, String>,
    pub profile: String,
    pub controllers: Vec<PathBuf>,
    pub null_device: bool,
    /// The input the computer's USB audio arrives on; empty: none.
    pub usb_audio: String,
    /// The output a computer's USB audio input is sent to (#435); empty: none.
    pub usb_audio_out: String,
}

impl Default for AudioConfiguration {
    fn default() -> Self {
        AudioConfiguration {
            input_device: String::new(),
            output_device: String::new(),
            inputs: Vec::new(),
            explicit_inputs: false,
            explicit_no_inputs: false,
            outputs: vec![0, 1],
            explicit_outputs: false,
            buffer_frames: 0,
            device_channels: 0,
            sample_rate: 0,
            panel_device: String::new(),
            panel_map: String::new(),
            keyboard_device: String::new(),
            keyboard_local_off: false,
            input_keys: String::new(),
            input_key_map: BTreeMap::new(),
            profile: String::new(),
            controllers: Vec::new(),
            null_device: false,
            usb_audio: String::new(),
            usb_audio_out: String::new(),
        }
    }
}

impl AudioConfiguration {
    /// Whether `name` is one of the audio options (`AudioConfiguration::isOption`).
    pub fn is_option(name: &str) -> bool {
        matches!(
            name,
            "--audio-inputs"
                | "--audio-outputs"
                | "--input-device"
                | "--output-device"
                | "--buffer-frames"
                | "--device-channels"
                | "--sample-rate"
                | "--panel-device"
                | "--panel-map"
                | "--keyboard-device"
                | "--keyboard-local"
                | "--input-keys"
                | "--input-key-map"
                | "--device-profile"
                | "--controller"
                | "--audio"
                | "--usb-audio"
                | "--usb-audio-out"
        )
    }

    /// Sets one option, with the same acceptance rules and error messages as `setOption`.
    pub fn set_option(&mut self, name: &str, value: &str) -> Result<(), ConfigError> {
        if value.is_empty() || value.as_bytes().contains(&0) {
            return Err(ConfigError::Invalid("Empty or invalid audio option"));
        }
        match name {
            "--audio-inputs" => {
                self.inputs = Self::parse_channels(value)?;
                self.explicit_inputs = true;
                self.explicit_no_inputs = self.inputs.is_empty();
            }
            "--audio-outputs" => {
                self.outputs = Self::parse_channels(value)?;
                self.explicit_outputs = true;
            }
            "--input-device" => self.input_device = value.to_string(),
            "--output-device" => self.output_device = value.to_string(),
            "--usb-audio" => self.usb_audio = value.to_string(),
            "--usb-audio-out" => self.usb_audio_out = value.to_string(),
            "--panel-device" => self.panel_device = value.to_string(),
            "--panel-map" => self.panel_map = value.to_string(),
            "--keyboard-device" => self.keyboard_device = value.to_string(),
            "--keyboard-local" => {
                if value != "off" {
                    return Err(ConfigError::Invalid("--keyboard-local takes off"));
                }
                self.keyboard_local_off = true;
            }
            "--input-keys" => self.input_keys = value.to_string(),
            "--input-key-map" => self.input_key_map = Self::parse_key_map(value)?,
            "--device-profile" => self.profile = value.to_string(),
            "--controller" => {
                // AudioConfiguration.h:49 uses std::filesystem::absolute(value).string():
                // join a relative path to current_path without normalizing `.` or separators.
                // PathBuf also retains non-UTF-8 bytes in the current directory on Unix.
                let path = PathBuf::from(value);
                let path = if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir()
                        .map(|current| current.join(path))
                        .map_err(|_| ConfigError::Invalid("Invalid audio controller path"))?
                };
                self.controllers.push(path);
            }
            "--buffer-frames" => self.buffer_frames = Self::number(value, 16, 8192, "--buffer-frames is 16 to 8192")?,
            "--device-channels" => self.device_channels = Self::number(value, 1, 256, "--device-channels is 1 to 256")?,
            "--sample-rate" => self.sample_rate = Self::number(value, 8000, 384000, "--sample-rate is 8000 to 384000")?,
            "--audio" => {
                if value != "null" {
                    return Err(ConfigError::Invalid("--audio takes null"));
                }
                self.null_device = true;
            }
            _ => return Err(ConfigError::Invalid("Unknown audio option")),
        }
        Ok(())
    }

    /// Checks all configuration invariants (`AudioConfiguration::validate`).
    pub fn validate(&self) -> Result<(), ConfigError> {
        for list in [&self.inputs, &self.outputs] {
            let mut seen = [false; 256];
            for &channel in list {
                if channel >= 256 {
                    return Err(ConfigError::InvalidOrDuplicateChannel);
                }
                if seen[channel as usize] {
                    return Err(ConfigError::InvalidOrDuplicateChannel);
                }
                seen[channel as usize] = true;
            }
        }
        if self.outputs.is_empty() {
            return Err(ConfigError::NoOutputs);
        }
        if !self.explicit_outputs && self.outputs.as_slice() != [0, 1] {
            return Err(ConfigError::CustomOutputsWithoutExplicit);
        }
        if !self.usb_audio.is_empty() && self.inputs.len() + 2 > MAX_AUDIO_CHANNELS as usize {
            return Err(ConfigError::Invalid("--usb-audio takes two of the 256 input channels"));
        }
        if self.usb_audio.as_bytes().contains(&0) || self.usb_audio_out.as_bytes().contains(&0) || self.input_device.as_bytes().contains(&0) || self.output_device.as_bytes().contains(&0) {
            return Err(ConfigError::Invalid("Invalid audio device name"));
        }
        if self.panel_device.is_empty() != self.panel_map.is_empty() {
            return Err(ConfigError::Invalid("--panel-device and --panel-map come together"));
        }
        if self.keyboard_local_off && self.keyboard_device.is_empty() {
            return Err(ConfigError::Invalid("--keyboard-local needs --keyboard-device"));
        }
        if self.input_keys.is_empty() != self.input_key_map.is_empty() {
            return Err(ConfigError::Invalid("--input-keys and --input-key-map come together"));
        }
        for list in [&self.inputs, &self.outputs] {
            for &channel in list {
                if self.device_channels != 0 && channel >= self.device_channels {
                    return Err(ConfigError::ChannelBeyondDevice);
                }
            }
        }
        Ok(())
    }

    /// Revalidates and renders the options in the C++ header's order. Native `OsString`
    /// arguments preserve the bytes of controller paths, as C++ `std::string` does on POSIX.
    pub fn arguments(&self) -> Result<Vec<OsString>, ConfigError> {
        self.validate()?;
        let channels = |values: &[u32]| values.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let mut args = Vec::new();
        if self.null_device {
            args.extend([OsString::from("--audio"), OsString::from("null")]);
        }
        if !self.input_device.is_empty() {
            args.extend([OsString::from("--input-device"), OsString::from(self.input_device.clone())]);
        }
        if !self.output_device.is_empty() {
            args.extend([OsString::from("--output-device"), OsString::from(self.output_device.clone())]);
        }
        if !self.usb_audio.is_empty() {
            args.extend([OsString::from("--usb-audio"), OsString::from(self.usb_audio.clone())]);
        }
        if !self.usb_audio_out.is_empty() {
            args.extend([OsString::from("--usb-audio-out"), OsString::from(self.usb_audio_out.clone())]);
        }
        if !self.inputs.is_empty() {
            args.extend([OsString::from("--audio-inputs"), OsString::from(channels(&self.inputs))]);
        }
        if self.explicit_outputs {
            args.extend([OsString::from("--audio-outputs"), OsString::from(channels(&self.outputs))]);
        }
        if self.buffer_frames != 0 {
            args.extend([OsString::from("--buffer-frames"), OsString::from(self.buffer_frames.to_string())]);
        }
        if self.device_channels != 0 {
            args.extend([OsString::from("--device-channels"), OsString::from(self.device_channels.to_string())]);
        }
        if self.sample_rate != 0 {
            args.extend([OsString::from("--sample-rate"), OsString::from(self.sample_rate.to_string())]);
        }
        if !self.panel_device.is_empty() {
            args.extend([
                OsString::from("--panel-device"),
                OsString::from(self.panel_device.clone()),
                OsString::from("--panel-map"),
                OsString::from(self.panel_map.clone()),
            ]);
        }
        if !self.keyboard_device.is_empty() {
            args.extend([OsString::from("--keyboard-device"), OsString::from(self.keyboard_device.clone())]);
        }
        if self.keyboard_local_off {
            args.extend([OsString::from("--keyboard-local"), OsString::from("off")]);
        }
        if !self.input_keys.is_empty() {
            let map = self.input_key_map.iter().map(|(code, function)| format!("{code}={function}")).collect::<Vec<_>>().join(",");
            args.extend([
                OsString::from("--input-keys"),
                OsString::from(self.input_keys.clone()),
                OsString::from("--input-key-map"),
                OsString::from(map),
            ]);
        }
        if !self.profile.is_empty() {
            args.extend([OsString::from("--device-profile"), OsString::from(self.profile.clone())]);
        }
        for controller in &self.controllers {
            args.push(OsString::from("--controller"));
            args.push(controller.as_os_str().to_os_string());
        }
        Ok(args)
    }

    /// Parses an unsigned decimal integer in the inclusive range (`AudioConfiguration::number`).
    pub fn number(value: &str, low: u32, high: u32, why: &'static str) -> Result<u32, ConfigError> {
        match parse_u32_digits(value) {
            Some(number) if number >= low && number <= high => Ok(number),
            _ => Err(ConfigError::Invalid(why)),
        }
    }

    /// A channel list: `"none"` is empty; otherwise unique decimal indices 0..=255.
    pub fn parse_channels(text: &str) -> Result<Vec<u32>, ConfigError> {
        if text == "none" {
            return Ok(Vec::new());
        }
        let mut result = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let comma = rest.find(',');
            let item = match comma {
                Some(at) => &rest[..at],
                None => rest,
            };
            let number = parse_u32_digits(item).ok_or(ConfigError::Invalid("Audio channels must be unique zero-based indices 0..255"))?;
            if number >= 256 || result.contains(&number) {
                return Err(ConfigError::Invalid("Audio channels must be unique zero-based indices 0..255"));
            }
            result.push(number);
            match comma {
                None => return Ok(result),
                Some(at) => rest = &rest[at + 1..],
            }
        }
        Err(ConfigError::EmptyOrIncomplete)
    }

    /// Parses `CODE=FUNCTION,...`; codes are 0..=767 and occur once (`parseKeyMap`).
    pub fn parse_key_map(text: &str) -> Result<BTreeMap<u16, String>, ConfigError> {
        let mut result = BTreeMap::new();
        let mut rest = text;
        loop {
            let comma = rest.find(',');
            let item = match comma {
                Some(at) => &rest[..at],
                None => rest,
            };
            let equals = item.find('=').ok_or(ConfigError::Invalid("--input-key-map is CODE=FUNCTION,..."))?;
            if equals + 1 == item.len() {
                return Err(ConfigError::Invalid("--input-key-map is CODE=FUNCTION,..."));
            }
            let code = Self::number(&item[..equals], 0, 767, "an input key's code is 0 to 767")? as u16;
            if result.contains_key(&code) {
                return Err(ConfigError::Invalid("an input key's code is given twice"));
            }
            result.insert(code, item[equals + 1..].to_string());
            match comma {
                None => return Ok(result),
                Some(at) => rest = &rest[at + 1..],
            }
        }
    }
}

/// `std::from_chars` for an unsigned decimal integer: digits only, no sign or whitespace, overflow rejected.
fn parse_u32_digits(item: &str) -> Option<u32> {
    if item.is_empty() {
        return None;
    }
    let mut value = 0u32;
    for byte in item.bytes() {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}

/// Why `ChannelMap::new` refused a configuration or block size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelMapError {
    Configuration(ConfigError),
    /// `ChannelMap.h`: "Audio device needs a positive block size".
    ZeroMaxFrames,
    /// The output staging buffer's size overflowed or could not be allocated.
    TooLarge,
}

/// A CLAP audio port (`kick::clap::Port`), as `AudioLayout` carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioPort {
    pub id: u32,
    pub name: String,
    pub channels: u32,
    pub flags: u32,
}

/// The graph's external audio layout (`oscairn::AudioLayout`), as `ChannelMap::layout` returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioLayout {
    pub inputs: Vec<AudioPort>,
    pub outputs: Vec<AudioPort>,
}

/// Independent of the audio device so channel ordering and isolation can be tested without hardware
/// (`ChannelMap.h`'s `ChannelMap`). Open a contiguous prefix of physical device channels: callback indices then
/// agree with physical indices even on backends which compact active-channel arrays.
pub struct ChannelMap {
    config: AudioConfiguration,
    max_frames: u32,
    output_buffer: Vec<f32>,
    mapped_outputs: [bool; MAX_AUDIO_CHANNELS as usize],
    captures: bool,
}

impl ChannelMap {
    /// Builds a map for `config`, with a positive block size `max_frames` (`ChannelMap.h`'s constructor).
    pub fn new(config: AudioConfiguration, max_frames: u32) -> Result<Self, ChannelMapError> {
        config.validate().map_err(ChannelMapError::Configuration)?;
        if max_frames == 0 {
            return Err(ChannelMapError::ZeroMaxFrames);
        }
        let total = (config.outputs.len() as u64) * u64::from(max_frames);
        let total = usize::try_from(total).map_err(|_| ChannelMapError::TooLarge)?;
        let mut output_buffer = Vec::new();
        output_buffer.try_reserve_exact(total).map_err(|_| ChannelMapError::TooLarge)?;
        output_buffer.resize(total, 0.0);
        let mut mapped_outputs = [false; MAX_AUDIO_CHANNELS as usize];
        for &c in &config.outputs {
            mapped_outputs[c as usize] = true;
        }
        Ok(ChannelMap { config, max_frames, output_buffer, mapped_outputs, captures: true })
    }

    /// Whether the device has the inputs of the map. False: `process` needs none and renders with none.
    pub fn set_captures(&mut self, captures: bool) {
        self.captures = captures;
    }

    /// Update the mapped hardware input channels while no stream is running (#1017).
    pub fn set_inputs(&mut self, inputs: Vec<u32>) {
        self.config.inputs = inputs;
    }

    pub fn configuration(&self) -> &AudioConfiguration {
        &self.config
    }

    /// The channels a list requires, or 0 for an empty list (`ChannelMap.h`'s `required`). A maximum of
    /// `u32::MAX` wraps to 0 as the C++ `uint32_t` arithmetic does.
    pub fn required(channels: &[u32]) -> u32 {
        match channels.iter().max() {
            Some(&max) => max.wrapping_add(1),
            None => 0,
        }
    }

    /// The graph's external audio layout for this device map (`ChannelMap.h`'s `layout`).
    pub fn layout(&self) -> AudioLayout {
        let mut inputs = if self.config.inputs.is_empty() {
            Vec::new()
        } else {
            vec![AudioPort { id: 0, name: "Device inputs".to_string(), channels: self.config.inputs.len() as u32, flags: 0 }]
        };
        if !self.config.usb_audio.is_empty() {
            inputs.push(AudioPort { id: USB_PORT, name: "USB audio".to_string(), channels: 2, flags: 0 });
        }
        let outputs = vec![AudioPort { id: 0, name: "Device outputs".to_string(), channels: self.config.outputs.len() as u32, flags: 0 }];
        AudioLayout { inputs, outputs }
    }

    /// Renders `frames` frames in blocks of at most `max_frames` (`ChannelMap.h`'s `process`). `inputs` and
    /// `outputs` are the device's channel arrays; `None` is a null channel pointer. Render must overwrite every
    /// logical output, including silence on failure. Capture points into the device buffers; playback is staged
    /// separately until render returns, preserving duplex aliasing without a second capture copy.
    ///
    /// `render` is called with the mapped input slices (at the block's offset), the mapped staging output slices,
    /// the block's frames and its offset into the callback's buffer. Returns false, after silencing the device
    /// outputs, for a null array entry, a missing required channel, a short buffer or a zero block size.
    pub fn process<F>(&mut self, inputs: &[Option<&[f32]>], outputs: &mut [Option<&mut [f32]>], frames: u32, mut render: F) -> bool
    where
        F: FnMut(&[&[f32]], &mut [&mut [f32]], u32, u32) -> bool,
    {
        let mapped_inputs: &[u32] = if self.captures { &self.config.inputs } else { &[] };
        let ni = inputs.len();
        let no = outputs.len();
        let mono_default = !self.config.explicit_outputs && no == 1;
        if no == 0
            || frames == 0
            || ni > MAX_AUDIO_CHANNELS as usize
            || no > MAX_AUDIO_CHANNELS as usize
            || ni < Self::required(mapped_inputs) as usize
            || (!mono_default && no < Self::required(&self.config.outputs) as usize)
        {
            Self::silence(outputs, frames);
            return false;
        }
        let frame_count = frames as usize;
        for &c in mapped_inputs {
            match inputs.get(c as usize) {
                Some(Some(slice)) if slice.len() >= frame_count => {}
                _ => {
                    Self::silence(outputs, frames);
                    return false;
                }
            }
        }
        for &c in &self.config.outputs {
            if (c as usize) < no && !matches!(outputs.get(c as usize), Some(Some(_))) {
                Self::silence(outputs, frames);
                return false;
            }
        }
        if outputs.iter().any(|out| out.as_deref().is_some_and(|slice| slice.len() < frame_count)) {
            Self::silence(outputs, frames);
            return false;
        }

        let input_count = mapped_inputs.len();
        let output_count = self.config.outputs.len();
        let mut ok = true;
        let mut offset = 0u32;
        while offset < frames {
            let n = self.max_frames.min(frames - offset);
            let n_usize = n as usize;
            let offset_usize = offset as usize;

            let empty: &[f32] = &[];
            let mut in_slices: [&[f32]; MAX_AUDIO_CHANNELS as usize] = [empty; MAX_AUDIO_CHANNELS as usize];
            for (i, &c) in mapped_inputs.iter().enumerate() {
                if let Some(Some(slice)) = inputs.get(c as usize) {
                    in_slices[i] = &slice[offset_usize..offset_usize + n_usize];
                }
            }

            let rendered = {
                let mut out_slices: [&mut [f32]; MAX_AUDIO_CHANNELS as usize] = std::array::from_fn(|_| &mut [][..]);
                let mut remaining: &mut [f32] = &mut self.output_buffer;
                for out in out_slices.iter_mut().take(output_count) {
                    let (chunk, rest) = remaining.split_at_mut(self.max_frames as usize);
                    *out = &mut chunk[..n_usize];
                    remaining = rest;
                }
                render(&in_slices[..input_count], &mut out_slices[..output_count], n, offset)
            };
            ok = ok && rendered;

            for (c, output) in outputs.iter_mut().enumerate().take(no) {
                if !self.mapped_outputs[c] {
                    if let Some(slice) = output.as_deref_mut() {
                        slice[offset_usize..offset_usize + n_usize].fill(0.0);
                    }
                }
            }
            for c in 0..output_count {
                let dest = self.config.outputs[c] as usize;
                if dest < no {
                    if let Some(dest_slice) = outputs[dest].as_deref_mut() {
                        let source = &self.output_buffer[c * self.max_frames as usize..c * self.max_frames as usize + n_usize];
                        dest_slice[offset_usize..offset_usize + n_usize].copy_from_slice(source);
                    }
                }
            }
            offset += n;
        }
        ok
    }

    fn silence(outputs: &mut [Option<&mut [f32]>], frames: u32) {
        let n = frames as usize;
        for out in outputs.iter_mut() {
            if let Some(slice) = out.as_deref_mut() {
                let len = n.min(slice.len());
                slice[..len].fill(0.0);
            }
        }
    }
}
