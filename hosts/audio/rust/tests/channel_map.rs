// SPDX-License-Identifier: AGPL-3.0-or-later
//
// ChannelMap and AudioConfiguration's channel parsing/validation against the C++ (hosts/audio/ChannelMap.h): the
// same scripts through both, every return, callback input, output buffer bit and layout field compared. The C++'s
// answers are recorded (tests/recorded/channel_map.txt); nothing touches an audio device.

use oscairn_audio_host::channel_map::{AudioConfiguration, ChannelMap, ConfigError};
use std::fmt::Write;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/channel_map.txt"));

fn run_oracle(input: &[u8]) -> String {
    CPP.text(input)
}

fn hex_encode(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "-".to_string();
    }
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

fn hex_name(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

fn initial_input(channel: usize, frame: usize) -> f32 {
    (channel as i32 * 1000 + frame as i32) as f32
}

fn initial_output(channel: usize, frame: usize) -> f32 {
    -((channel as i32 * 1000 + frame as i32) as f32 + 0.5f32)
}

#[derive(Clone)]
struct Call {
    in_array: bool,
    in_present: Vec<bool>,
    out_array: bool,
    out_present: Vec<bool>,
    frames: u32,
    mode: u32,
}

struct Script {
    oracle_input: String,
    rust_output: String,
    map: Option<ChannelMap>,
}

impl Script {
    fn new() -> Self {
        Script { oracle_input: String::new(), rust_output: String::new(), map: None }
    }

    fn parse(&mut self, text: &str) {
        writeln!(self.oracle_input, "parse {}", hex_encode(text.as_bytes())).unwrap();
        match AudioConfiguration::parse_channels(text) {
            Ok(values) => {
                write!(self.rust_output, "parse ok {}", values.len()).unwrap();
                for v in values {
                    write!(self.rust_output, " {v}").unwrap();
                }
                self.rust_output.push('\n');
            }
            Err(_) => self.rust_output.push_str("parse err\n"),
        }
    }

    fn required(&mut self, values: &[u32]) {
        write!(self.oracle_input, "required {}", values.len()).unwrap();
        for v in values {
            write!(self.oracle_input, " {v}").unwrap();
        }
        self.oracle_input.push('\n');
        writeln!(self.rust_output, "required {}", ChannelMap::required(values)).unwrap();
    }

    fn config(&mut self, config: &AudioConfiguration, max_frames: u32) {
        write!(self.oracle_input, "config {}", config.inputs.len()).unwrap();
        for v in &config.inputs {
            write!(self.oracle_input, " {v}").unwrap();
        }
        write!(self.oracle_input, " {}", config.outputs.len()).unwrap();
        for v in &config.outputs {
            write!(self.oracle_input, " {v}").unwrap();
        }
        writeln!(self.oracle_input, " {} {} {}", u8::from(config.explicit_outputs), config.device_channels, max_frames).unwrap();
        match ChannelMap::new(config.clone(), max_frames) {
            Ok(map) => {
                self.rust_output.push_str("map ok\n");
                let layout = map.layout();
                for p in &layout.inputs {
                    writeln!(self.rust_output, "port in {} {} {} {}", p.id, hex_name(&p.name), p.channels, p.flags).unwrap();
                }
                for p in &layout.outputs {
                    writeln!(self.rust_output, "port out {} {} {} {}", p.id, hex_name(&p.name), p.channels, p.flags).unwrap();
                }
                self.map = Some(map);
            }
            Err(_) => {
                self.rust_output.push_str("map err\n");
                self.map = None;
            }
        }
    }

    fn call(&mut self, call: &Call) {
        write!(self.oracle_input, "call {} {}", u8::from(call.in_array), call.in_present.len()).unwrap();
        for p in &call.in_present {
            write!(self.oracle_input, " {}", u8::from(*p)).unwrap();
        }
        write!(self.oracle_input, " {} {}", u8::from(call.out_array), call.out_present.len()).unwrap();
        for p in &call.out_present {
            write!(self.oracle_input, " {}", u8::from(*p)).unwrap();
        }
        writeln!(self.oracle_input, " {} {}", call.frames, call.mode).unwrap();

        let Some(map) = self.map.as_mut() else {
            self.rust_output.push_str("call no-map\n");
            return;
        };
        let capacity = call.frames.max(1) as usize;
        let mut in_buffers: Vec<Vec<f32>> = call.in_present.iter().map(|_| Vec::new()).collect();
        for (c, present) in call.in_present.iter().enumerate() {
            if *present {
                let mut buffer = vec![0.0f32; capacity];
                for (f, v) in buffer.iter_mut().enumerate() {
                    *v = initial_input(c, f);
                }
                in_buffers[c] = buffer;
            }
        }
        let mut out_buffers: Vec<Vec<f32>> = call.out_present.iter().map(|_| Vec::new()).collect();
        for (c, present) in call.out_present.iter().enumerate() {
            if *present {
                let mut buffer = vec![0.0f32; capacity];
                for (f, v) in buffer.iter_mut().enumerate() {
                    *v = initial_output(c, f);
                }
                out_buffers[c] = buffer;
            }
        }
        let inputs: Vec<Option<&[f32]>> =
            in_buffers.iter().enumerate().map(|(c, buffer)| if call.in_present[c] && call.in_array { Some(&buffer[..]) } else { None }).collect();
        let mut outputs: Vec<Option<&mut [f32]>> =
            out_buffers.iter_mut().enumerate().map(|(c, buffer)| if call.out_present[c] && call.out_array { Some(&mut buffer[..]) } else { None }).collect();
        let mode = call.mode;
        let mut trace = String::new();
        let ok = map.process(&inputs, &mut outputs, call.frames, |ins, outs, n, offset| {
            writeln!(trace, "render {} {} {} {}", ins.len(), outs.len(), n, offset).unwrap();
            for (k, input) in ins.iter().enumerate() {
                for (f, value) in input[..n as usize].iter().enumerate() {
                    writeln!(trace, "in {k} {f} {:08x}", value.to_bits()).unwrap();
                }
            }
            match mode {
                0 => {
                    for (k, output) in outs.iter_mut().enumerate() {
                        for f in 0..n as usize {
                            output[f] = if k < ins.len() { ins[k][f] } else { 0.0 };
                        }
                    }
                    true
                }
                1 => {
                    if !outs.is_empty() {
                        outs[0][..n as usize].fill(0.5);
                    }
                    if outs.len() > 1 {
                        outs[1][..n as usize].fill(0.0);
                    }
                    false
                }
                2 => {
                    if !outs.is_empty() {
                        outs[0][..n as usize].fill(0.25);
                    }
                    if outs.len() > 1 {
                        outs[1][..n as usize].fill(0.75);
                    }
                    true
                }
                3 => true,
                4 => {
                    for (k, output) in outs.iter_mut().enumerate() {
                        for f in 0..n as usize {
                            output[f] = ((k as i32 * 100 + f as i32 + offset as i32) as f32) * 0.25f32;
                        }
                    }
                    true
                }
                5 => false,
                6 => {
                    const PATTERNS: [u32; 8] = [0x7fc0_0001, 0x8000_0000, 0x7f80_0000, 0xff80_0000, 0x3f80_0001, 0x0000_0001, 0x0000_0000, 0xbf80_0000];
                    for (k, output) in outs.iter_mut().enumerate() {
                        for f in 0..n as usize {
                            output[f] = f32::from_bits(PATTERNS[(k + f + offset as usize) % 8]);
                        }
                    }
                    true
                }
                _ => false,
            }
        });
        self.rust_output.push_str(&trace);
        writeln!(self.rust_output, "result {}", u8::from(ok)).unwrap();
        for (c, present) in call.out_present.iter().enumerate() {
            write!(self.rust_output, "out {c}").unwrap();
            if *present && call.out_array {
                for value in out_buffers[c].iter().take(call.frames as usize) {
                    write!(self.rust_output, " {:08x}", value.to_bits()).unwrap();
                }
            } else {
                self.rust_output.push_str(" null");
            }
            self.rust_output.push('\n');
        }
    }

    fn compare(mut self, name: &str) {
        self.oracle_input.push_str("exit\n");
        let expected = run_oracle(self.oracle_input.as_bytes());
        assert!(expected == self.rust_output, "{name}:\n--- C++\n{expected}\n--- Rust\n{}", self.rust_output);
    }
}

fn present_all(n: usize) -> Vec<bool> {
    vec![true; n]
}

#[test]
fn parse_channels_matches_the_cpp() {
    let mut s = Script::new();
    // hosts/audio/channel_map_test.cpp, and boundaries and hostile text.
    for text in [
        "",
        "none",
        "None",
        "NONE",
        "none ",
        "1,",
        "1,1",
        "-1",
        "256",
        "1.5",
        "1,,2",
        "4,1,0",
        "0",
        "255",
        "0,255",
        "255,0",
        "01,02",
        " 1",
        "1 ",
        "+1",
        "1, 2",
        "1,2,",
        ",",
        "99999999999999999999",
        "4294967295",
        "4294967296",
        "none,1",
        "1,none",
        "000",
        "\0",
        "1\0",
        "é",
        "1,2,3,4,5,6,7,8,9,10",
        "0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128,129,130,131,132,133,134,135,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,153,154,155,156,157,158,159,160,161,162,163,164,165,166,167,168,169,170,171,172,173,174,175,176,177,178,179,180,181,182,183,184,185,186,187,188,189,190,191,192,193,194,195,196,197,198,199,200,201,202,203,204,205,206,207,208,209,210,211,212,213,214,215,216,217,218,219,220,221,222,223,224,225,226,227,228,229,230,231,232,233,234,235,236,237,238,239,240,241,242,243,244,245,246,247,248,249,250,251,252,253,254,255",
        "0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128,129,130,131,132,133,134,135,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,153,154,155,156,157,158,159,160,161,162,163,164,165,166,167,168,169,170,171,172,173,174,175,176,177,178,179,180,181,182,183,184,185,186,187,188,189,190,191,192,193,194,195,196,197,198,199,200,201,202,203,204,205,206,207,208,209,210,211,212,213,214,215,216,217,218,219,220,221,222,223,224,225,226,227,228,229,230,231,232,233,234,235,236,237,238,239,240,241,242,243,244,245,246,247,248,249,250,251,252,253,254,255,256",
    ] {
        s.parse(text);
    }
    s.compare("parseChannels");
}

#[test]
fn required_and_configuration_validation_match_the_cpp() {
    let mut s = Script::new();
    for values in [&[][..], &[0][..], &[0, 1], &[4, 1, 0], &[255], &[255, 0], &[u32::MAX], &[u32::MAX, 1]] {
        s.required(values);
    }
    let configs: Vec<(AudioConfiguration, u32)> = vec![
        (AudioConfiguration::default(), 37),
        (AudioConfiguration { inputs: vec![4, 1], outputs: vec![5, 2], explicit_outputs: true, device_channels: 0, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![], outputs: vec![], explicit_outputs: false, device_channels: 0, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![1, 1], outputs: vec![0, 1], explicit_outputs: false, device_channels: 0, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![], outputs: vec![1, 1], explicit_outputs: true, device_channels: 0, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![256], outputs: vec![0, 1], explicit_outputs: false, device_channels: 0, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![], outputs: vec![256], explicit_outputs: true, device_channels: 0, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![], outputs: vec![2, 1], explicit_outputs: false, device_channels: 0, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![], outputs: vec![0, 1], explicit_outputs: true, device_channels: 0, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![], outputs: vec![15, 16], explicit_outputs: true, device_channels: 16, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![], outputs: vec![7, 6], explicit_outputs: true, device_channels: 16, ..AudioConfiguration::default() }, 128),
        (AudioConfiguration { inputs: vec![0], outputs: vec![0, 1], explicit_outputs: false, device_channels: 1, ..AudioConfiguration::default() }, 37),
        (AudioConfiguration { inputs: vec![], outputs: vec![0, 1], explicit_outputs: false, device_channels: 0, ..AudioConfiguration::default() }, 0),
        (AudioConfiguration { inputs: vec![], outputs: vec![0, 1], explicit_outputs: false, device_channels: 0, ..AudioConfiguration::default() }, 1),
        (AudioConfiguration { inputs: vec![], outputs: vec![0, 1], explicit_outputs: false, device_channels: 0, ..AudioConfiguration::default() }, 512),
    ];
    for (config, max_frames) in &configs {
        s.config(config, *max_frames);
    }
    s.compare("required and configuration validation");
}

#[test]
fn process_matches_the_cpp_on_reference_boundaries_and_hostile_inputs() {
    let mut s = Script::new();
    let stereo_map =
        AudioConfiguration { inputs: vec![4, 1], outputs: vec![5, 2], explicit_outputs: true, device_channels: 0, ..AudioConfiguration::default() };
    s.config(&stereo_map, 37);
    // hosts/audio/channel_map_test.cpp's mapped rendering: six device channels, 100 frames in 37-frame blocks.
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: present_all(6), frames: 100, mode: 0 });
    // Renderer error: false is reported, valid independent bus preserved, renderer's silence preserved.
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: present_all(6), frames: 100, mode: 1 });
    // A full 128-frame block, a single frame, a one-frame block boundary, and the stale staging buffer.
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: present_all(6), frames: 128, mode: 6 });
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: present_all(6), frames: 1, mode: 3 });
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: present_all(6), frames: 37, mode: 4 });
    // Missing cue hardware (only 2 outputs): rejected before rendering, silenced.
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: present_all(2), frames: 100, mode: 0 });
    // A mapped output pointer null: rejected and silenced.
    let mut out_present = present_all(6);
    out_present[5] = false;
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present, frames: 100, mode: 0 });
    // A mapped input pointer null: rejected and silenced.
    let mut in_present = present_all(6);
    in_present[4] = false;
    s.call(&Call { in_array: true, in_present, out_array: true, out_present: present_all(6), frames: 100, mode: 0 });
    // Hostile counts and block sizes: zero frames, no outputs, over the channel limit, null array entries.
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: present_all(6), frames: 0, mode: 0 });
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: vec![], frames: 10, mode: 0 });
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: present_all(6), frames: 10, mode: 5 });
    s.call(&Call { in_array: true, in_present: vec![false; 257], out_array: true, out_present: present_all(6), frames: 2, mode: 0 });
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: true, out_present: vec![false; 257], frames: 2, mode: 0 });
    // Null output array with six outputs: rejected, nothing written.
    s.call(&Call { in_array: true, in_present: present_all(6), out_array: false, out_present: vec![false; 6], frames: 10, mode: 0 });
    // Null input array with zero inputs is the ordinary empty input.
    s.call(&Call { in_array: false, in_present: vec![], out_array: true, out_present: present_all(6), frames: 10, mode: 2 });

    // Default stereo device: mono policy with one output, two outputs, explicit one output.
    let default = AudioConfiguration::default();
    s.config(&default, 37);
    s.call(&Call { in_array: true, in_present: vec![], out_array: true, out_present: present_all(1), frames: 100, mode: 2 });
    s.call(&Call { in_array: true, in_present: vec![], out_array: true, out_present: present_all(2), frames: 100, mode: 2 });
    let explicit_stereo =
        AudioConfiguration { inputs: vec![], outputs: vec![0, 1], explicit_outputs: true, device_channels: 0, ..AudioConfiguration::default() };
    s.config(&explicit_stereo, 37);
    s.call(&Call { in_array: true, in_present: vec![], out_array: true, out_present: present_all(1), frames: 100, mode: 2 });

    // A profile's 16-channel device (RFC 0024): main left and right on the mapped slots, other slots silent.
    for slots in [vec![0u32, 1], vec![7, 6]] {
        let tdm = AudioConfiguration { inputs: vec![], outputs: slots, explicit_outputs: true, device_channels: 16, ..AudioConfiguration::default() };
        s.config(&tdm, 128);
        s.call(&Call { in_array: true, in_present: vec![], out_array: true, out_present: present_all(16), frames: 128, mode: 2 });
    }

    // Boundaries: ni/no = 256, one mapped input at channel 255, one mapped output at channel 255.
    let max_in = AudioConfiguration { inputs: vec![255], outputs: vec![0, 1], explicit_outputs: false, device_channels: 0, ..AudioConfiguration::default() };
    s.config(&max_in, 64);
    let mut in_present = vec![false; 256];
    in_present[255] = true;
    s.call(&Call { in_array: true, in_present, out_array: true, out_present: present_all(2), frames: 2, mode: 0 });
    let max_out = AudioConfiguration { inputs: vec![], outputs: vec![0, 255], explicit_outputs: true, device_channels: 0, ..AudioConfiguration::default() };
    s.config(&max_out, 64);
    let mut out_present = vec![false; 256];
    out_present[0] = true;
    out_present[255] = true;
    s.call(&Call { in_array: true, in_present: vec![], out_array: true, out_present, frames: 2, mode: 4 });

    s.compare("ChannelMap::process");
}

#[test]
fn rust_only_hostile_configuration_is_an_error_not_a_panic() {
    assert_eq!(ChannelMap::new(AudioConfiguration::default(), 0).err(), Some(oscairn_audio_host::channel_map::ChannelMapError::ZeroMaxFrames));
    assert_eq!(
        ChannelMap::new(AudioConfiguration { outputs: vec![], ..AudioConfiguration::default() }, 16).err(),
        Some(oscairn_audio_host::channel_map::ChannelMapError::Configuration(ConfigError::NoOutputs))
    );
    assert_eq!(
        ChannelMap::new(AudioConfiguration { outputs: vec![0, 256], explicit_outputs: true, ..AudioConfiguration::default() }, 16).err(),
        Some(oscairn_audio_host::channel_map::ChannelMapError::Configuration(ConfigError::InvalidOrDuplicateChannel))
    );
    assert_eq!(
        ChannelMap::new(AudioConfiguration { outputs: vec![0, 1, 1], explicit_outputs: true, ..AudioConfiguration::default() }, 16).err(),
        Some(oscairn_audio_host::channel_map::ChannelMapError::Configuration(ConfigError::InvalidOrDuplicateChannel))
    );
    assert_eq!(
        ChannelMap::new(AudioConfiguration { outputs: vec![2, 1], explicit_outputs: false, ..AudioConfiguration::default() }, 16).err(),
        Some(oscairn_audio_host::channel_map::ChannelMapError::Configuration(ConfigError::CustomOutputsWithoutExplicit))
    );
    assert_eq!(
        ChannelMap::new(AudioConfiguration { outputs: vec![0, 16], explicit_outputs: true, device_channels: 16, ..AudioConfiguration::default() }, 16).err(),
        Some(oscairn_audio_host::channel_map::ChannelMapError::Configuration(ConfigError::ChannelBeyondDevice))
    );
}

#[test]
fn process_matches_the_cpp_on_randomized_cases() {
    let mut s = Script::new();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |n: u32| -> u32 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((state >> 33) % u64::from(n)) as u32
    };
    for case in 0..60 {
        let input_count = next(4) as usize;
        let output_count = 1 + next(4) as usize;
        let mut inputs = Vec::new();
        while inputs.len() < input_count {
            let c = next(16);
            if !inputs.contains(&c) {
                inputs.push(c);
            }
        }
        let mut outputs = Vec::new();
        while outputs.len() < output_count {
            let c = next(16);
            if !outputs.contains(&c) {
                outputs.push(c);
            }
        }
        let explicit = next(2) == 0;
        let config = AudioConfiguration { inputs, outputs, explicit_outputs: explicit, device_channels: 0, ..AudioConfiguration::default() };
        let max_frames = 1 + next(64);
        s.config(&config, max_frames);
        for _ in 0..(1 + next(2)) {
            let ni = if config.inputs.is_empty() { 0 } else { ChannelMap::required(&config.inputs) as usize + next(3) as usize };
            let no = ChannelMap::required(&config.outputs) as usize + next(4) as usize;
            let ni = ni.min(20);
            let no = no.min(20);
            let mut in_present = Vec::new();
            for c in 0..ni {
                in_present.push(config.inputs.contains(&(c as u32)) || next(2) == 0);
            }
            let mut out_present = Vec::new();
            for c in 0..no {
                out_present.push(config.outputs.contains(&(c as u32)) || next(2) == 0);
            }
            let frames = next(120);
            let mode = next(7);
            s.call(&Call { in_array: true, in_present, out_array: true, out_present, frames, mode });
        }
        // Keep each case's name useful if a random case differs.
        let _ = case;
    }
    s.compare("randomized ChannelMap::process");
}
