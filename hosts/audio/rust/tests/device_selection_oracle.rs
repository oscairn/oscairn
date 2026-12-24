// SPDX-License-Identifier: AGPL-3.0-or-later
// Device selection against the pure helpers of the C++ it replaced, their answers recorded
// (tests/recorded/device_selection.txt). No real device is opened.
#![cfg(feature = "host")]

use oscairn_audio_host::cpal_backend::{parse_device_list, CpalCaps};
use oscairn_audio_host::channel_map::AudioConfiguration;
use oscairn_audio_host::device_selection::{
    device_candidates, make_stream_request, open_null, validate_device_setting, AudioDevice, AudioDevices, AudioSetting,
    DeviceSettings, NullDevice, StreamRequest,
};
use std::fmt::Write as _;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/device_selection.txt"));

fn run_oracle(args: &[String]) -> String {
    CPP.text(args.join("\n"))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

fn hex_text(text: &str) -> String {
    hex(text.as_bytes())
}

fn bits(value: f64) -> String {
    format!("{:016x}", value.to_bits())
}

fn list_output(names: Vec<Vec<u8>>) -> String {
    let mut out = String::new();
    for name in names {
        out.push_str(&hex(&name));
        out.push(' ');
    }
    out.push('\n');
    out
}

#[test]
fn cpal_listing_matches_the_cpp_byte_for_byte() {
    let cases: Vec<(&[u8], i32)> = vec![
        (b"Studio\nHeadphones\n", 2),
        (b"Studio\n\nHeadphones", 1),
        (b"Studio\n", 0),
        (b"Studio\n", -1),
        (b"A\0B\n", 1),
        (b"A\r\n", 1),
        (&[0xff, b'\n'], 1),
        (b"one\ntwo\nthree", i32::MAX),
    ];
    for (buffer, count) in cases {
        let args = vec!["list".into(), count.to_string(), hex(buffer)];
        assert_eq!(run_oracle(&args), list_output(parse_device_list(buffer, count)), "list count {count}");
    }
}

#[test]
fn cpal_capabilities_match_rates_bits_and_buffer_sizes() {
    let base = CpalCaps {
        max_channels: 8,
        default_rate: 48000,
        rate_count: 3,
        rates: [44100, 48000, 96000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        buffer_min: 48,
        buffer_max: 600,
    };
    let mut hostile = base.clone();
    hostile.rate_count = u32::MAX;
    let unknown = CpalCaps { rate_count: 0, buffer_min: 0, buffer_max: 0, ..base.clone() };
    let ends = CpalCaps { buffer_min: u32::MAX, buffer_max: u32::MAX, ..base };
    for raw in [base, hostile, unknown, ends] {
        let mut args = vec![
            "caps".into(),
            raw.max_channels.to_string(),
            raw.default_rate.to_string(),
            raw.rate_count.to_string(),
        ];
        args.extend(raw.rates.iter().map(u32::to_string));
        args.push(raw.buffer_min.to_string());
        args.push(raw.buffer_max.to_string());
        let caps = raw.into_caps();
        let mut expected = format!("caps {}", caps.channels);
        for rate in caps.rates {
            write!(expected, " r{}", bits(rate)).unwrap();
        }
        for size in caps.buffer_sizes {
            write!(expected, " b{size}").unwrap();
        }
        expected.push('\n');
        assert_eq!(run_oracle(&args), expected);
    }
}

fn channels(values: &[u32]) -> String {
    if values.is_empty() {
        "-".into()
    } else {
        values.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
    }
}

fn boolean(value: bool) -> String {
    if value { "1".into() } else { "0".into() }
}

fn optional_text(value: Option<&str>) -> String {
    value.map_or_else(|| "-".into(), hex_text)
}

fn candidate_output(candidates: Vec<oscairn_audio_host::device_selection::DeviceCandidate>) -> String {
    let mut expected = format!("candidates {}", candidates.len());
    for candidate in candidates {
        write!(expected, " {}:{}:{}", hex_text(&candidate.source), hex_text(&candidate.output), hex_text(&candidate.input)).unwrap();
    }
    expected.push('\n');
    expected
}

fn check_candidates(config: AudioConfiguration, settings: DeviceSettings, choice: AudioSetting) {
    let args = vec![
        "candidates".into(),
        channels(&config.inputs),
        channels(&config.outputs),
        boolean(config.explicit_outputs),
        config.device_channels.to_string(),
        hex_text(&settings.input_device),
        hex_text(&settings.output_device),
        boolean(settings.null_device),
        optional_text(choice.output.as_deref()),
        optional_text(choice.input.as_deref()),
    ];
    let expected = candidate_output(device_candidates(&config, &settings, &choice));
    assert_eq!(run_oracle(&args), expected);
}

fn check_request(config: AudioConfiguration, output: &str, input: &str, rate: f64, frames: u32) {
    let args = vec![
        "request".into(),
        channels(&config.inputs),
        channels(&config.outputs),
        boolean(config.explicit_outputs),
        config.device_channels.to_string(),
        hex_text(output),
        hex_text(input),
        bits(rate),
        frames.to_string(),
    ];
    let request = make_stream_request(&config, output, input, rate, frames);
    let expected = format!(
        "request {} {} {} {} {} {} {}\n",
        request.input_channels,
        request.output_channels,
        request.exact_channels as u8,
        hex_text(&request.output),
        hex_text(&request.input),
        bits(request.rate),
        request.frames
    );
    assert_eq!(run_oracle(&args), expected);
}

#[test]
fn startup_candidates_match_the_cpp() {
    let plain = AudioConfiguration::default();
    let profile = DeviceSettings { output_device: "Studio".into(), ..DeviceSettings::default() };
    let choice = AudioSetting { output: Some("Headphones".into()), ..AudioSetting::default() };
    check_candidates(plain.clone(), profile.clone(), choice.clone());
    check_candidates(plain.clone(), profile.clone(), AudioSetting::default());
    let fixed = AudioConfiguration { explicit_outputs: true, ..AudioConfiguration::default() };
    check_candidates(fixed.clone(), profile.clone(), AudioSetting::default());
    check_candidates(fixed, DeviceSettings::default(), AudioSetting::default());
    let null = DeviceSettings { null_device: true, ..DeviceSettings::default() };
    let wrapped_inputs = AudioConfiguration { inputs: vec![u32::MAX], ..AudioConfiguration::default() };
    let input_choice = AudioSetting { input: Some("Mic".into()), ..AudioSetting::default() };
    let candidates = device_candidates(&wrapped_inputs, &profile, &input_choice);
    assert_eq!(candidates.iter().map(|candidate| candidate.source.as_str()).collect::<Vec<_>>(), ["profile", "default"]);
    check_candidates(wrapped_inputs.clone(), profile.clone(), input_choice);
    let candidates = device_candidates(&wrapped_inputs, &null, &AudioSetting::default());
    assert_eq!(candidates[0].input, "");
    check_candidates(wrapped_inputs, null.clone(), AudioSetting::default());
    check_candidates(plain.clone(), null.clone(), choice);
    let inputs = AudioConfiguration { inputs: vec![0, 1], ..AudioConfiguration::default() };
    check_candidates(inputs, null, AudioSetting::default());
    let input_only = AudioSetting { input: Some("Mic".into()), ..AudioSetting::default() };
    check_candidates(AudioConfiguration::default(), DeviceSettings::default(), input_only);
    let empty_name = AudioSetting { output: Some(String::new()), ..AudioSetting::default() };
    check_candidates(AudioConfiguration::default(), DeviceSettings::default(), empty_name);
}

#[test]
fn stream_requests_match_the_cpp_at_boundaries() {
    check_request(AudioConfiguration::default(), "Studio", "", 48000.0, 256);
    let tdm = AudioConfiguration { inputs: vec![4, 1], outputs: vec![7, 6], explicit_outputs: true, device_channels: 16, ..AudioConfiguration::default() };
    check_request(tdm, "Interface", "Mic", 96000.0, 128);
    let wrapped = AudioConfiguration { outputs: vec![u32::MAX], explicit_outputs: true, ..AudioConfiguration::default() };
    check_request(wrapped, "", "", 0.0, 0);
    let huge = AudioConfiguration { device_channels: u32::MAX, ..AudioConfiguration::default() };
    check_request(huge, "", "", 44100.0, u32::MAX);
}

fn snapshot() -> AudioDevices {
    AudioDevices {
        outputs: vec![
            AudioDevice { name: "Studio".into(), sample_rates: vec![44100.0, 48000.0, 96000.0], buffer_sizes: vec![64, 128, 256, 512] },
            AudioDevice { name: "Headphones".into(), sample_rates: vec![48000.0], buffer_sizes: vec![128, 256] },
            AudioDevice { name: "Broken".into(), sample_rates: vec![44100.0, 48000.0, 96000.0], buffer_sizes: vec![64, 128, 256, 512] },
        ],
        output: "Studio".into(),
        ..AudioDevices::default()
    }
}

fn check_validation(current_output: Option<&str>, current_input: &str, inputs: &[u32], null: bool, fixed: bool, setting: AudioSetting) {
    let config = AudioConfiguration { inputs: inputs.to_vec(), ..AudioConfiguration::default() };
    let settings = DeviceSettings { null_device: null, ..DeviceSettings::default() };
    let mut now = if current_output.is_some() { snapshot() } else { AudioDevices::default() };
    now.output = current_output.unwrap_or_default().into();
    now.input = current_input.into();
    if !inputs.is_empty() {
        now.inputs = vec![AudioDevice { name: "Microphone".into(), sample_rates: vec![48000.0], buffer_sizes: vec![128] }];
    }
    let args = vec![
        "validate".into(),
        current_output.map_or_else(|| "-".into(), hex_text),
        hex_text(current_input),
        channels(inputs),
        boolean(null),
        boolean(fixed),
        optional_text(setting.output.as_deref()),
        optional_text(setting.input.as_deref()),
        setting.sample_rate.map_or_else(|| "-".into(), bits),
        setting.buffer_size.map_or_else(|| "-".into(), |size| size.to_string()),
    ];
    let expected = match validate_device_setting(&now, &setting, &config, &settings, fixed) {
        Ok(()) => "ok\n".into(),
        Err(error) => format!("err {}\n", hex_text(&error)),
    };
    assert_eq!(run_oracle(&args), expected);
}

#[test]
fn setting_validation_matches_the_cpp() {
    check_validation(Some("Studio"), "", &[], false, false, AudioSetting { output: Some("Headphones".into()), sample_rate: Some(48000.0), buffer_size: Some(256), ..AudioSetting::default() });
    check_validation(Some("Studio"), "", &[], false, false, AudioSetting { sample_rate: Some(12345.0), ..AudioSetting::default() });
    check_validation(Some("Studio"), "", &[], false, false, AudioSetting { output: Some("Headphones".into()), sample_rate: Some(96000.0), ..AudioSetting::default() });
    check_validation(Some("Studio"), "", &[], false, false, AudioSetting { buffer_size: Some(100), ..AudioSetting::default() });
    check_validation(Some("Studio"), "", &[], false, false, AudioSetting { output: Some("Nowhere".into()), ..AudioSetting::default() });
    check_validation(Some("Studio"), "", &[], false, false, AudioSetting { input: Some("Microphone".into()), ..AudioSetting::default() });
    check_validation(Some("Studio"), "", &[0, 1], false, false, AudioSetting { input: Some("Other".into()), ..AudioSetting::default() });
    check_validation(Some("Studio"), "", &[], false, true, AudioSetting { output: Some("Headphones".into()), ..AudioSetting::default() });
    check_validation(Some("null"), "", &[], true, true, AudioSetting { output: Some("Studio".into()), ..AudioSetting::default() });
    check_validation(Some("Studio"), "", &[], false, true, AudioSetting { output: Some("Studio".into()), buffer_size: Some(128), ..AudioSetting::default() });
    check_validation(None, "", &[], false, false, AudioSetting::default());
}

#[derive(Clone, Copy)]
struct NullCase<'a> {
    output: Option<&'a str>,
    output_channels: u32,
    input: Option<&'a str>,
    input_channels: u32,
    request_output: u32,
    request_input: u32,
    exact: bool,
    rate: f64,
    frames: u32,
    refuse: Option<&'a str>,
}

fn check_null(case: NullCase<'_>) {
    let NullCase { output, output_channels, input, input_channels, request_output, request_input, exact, rate, frames, refuse } = case;
    let args = vec![
        "null".into(),
        output.map_or_else(|| "-".into(), hex_text),
        output_channels.to_string(),
        input.map_or_else(|| "-".into(), hex_text),
        input_channels.to_string(),
        request_output.to_string(),
        request_input.to_string(),
        boolean(exact),
        bits(rate),
        frames.to_string(),
        refuse.map_or_else(|| "-".into(), hex_text),
    ];
    let outputs: Vec<NullDevice> = output
        .map(|name| NullDevice { name: name.into(), rates: vec![48000.0], buffer_sizes: vec![128], channels: output_channels })
        .into_iter()
        .collect();
    let inputs: Vec<NullDevice> = input
        .map(|name| NullDevice { name: name.into(), rates: vec![48000.0], buffer_sizes: vec![128], channels: input_channels })
        .into_iter()
        .collect();
    let request = StreamRequest {
        output: output.unwrap_or_default().into(),
        input: input.unwrap_or_default().into(),
        output_channels: request_output,
        input_channels: request_input,
        exact_channels: exact,
        rate,
        frames,
    };
    let result = open_null(&request, &outputs, &inputs, |name| {
        if refuse.is_some_and(|target| target == name) { "the fake device refuses to open".into() } else { String::new() }
    });
    let expected = match result {
        Ok(info) => format!(
            "ok {} {} {} {} {} {}\n",
            hex_text(&info.output),
            hex_text(&info.input),
            info.output_channels,
            info.input_channels,
            bits(info.rate),
            info.frames
        ),
        Err(error) => format!("err {}\n", hex_text(&error)),
    };
    assert_eq!(run_oracle(&args), expected);
}

#[test]
fn null_backend_opens_match_the_cpp() {
    let base = NullCase { output: Some("Interface"), output_channels: 8, input: None, input_channels: 0, request_output: 2, request_input: 0, exact: false, rate: 48000.0, frames: 128, refuse: None };
    check_null(base);
    check_null(NullCase { exact: true, ..base });
    check_null(NullCase { request_output: 9, exact: true, ..base });
    check_null(NullCase { request_output: 8, exact: true, ..base });
    check_null(NullCase { output: None, ..base });
    check_null(NullCase { output: Some("Studio"), output_channels: 2, ..base });
    check_null(NullCase { output: Some("Broken"), output_channels: 2, refuse: Some("Broken"), ..base });
    check_null(NullCase { output: Some("Studio"), output_channels: 2, input: Some("Mic"), input_channels: 8, request_input: 2, rate: 96000.0, frames: 256, ..base });
    check_null(NullCase { output: Some("Studio"), output_channels: 2, request_input: 1, ..base });
}
