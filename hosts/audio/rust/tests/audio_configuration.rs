// SPDX-License-Identifier: AGPL-3.0-or-later
//
// AudioConfiguration against what the C++ one answered (tests/recorded/audio_configuration.txt): every option,
// validation result, argument and dumped field is compared.
use oscairn_audio_host::channel_map::{AudioConfiguration, ChannelMap, ConfigError, USB_PORT};
use std::ffi::OsStr;
use std::fmt::Write as _;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/audio_configuration.txt"));

fn run_oracle(input: &[u8]) -> String {
    CPP.text(input)
}

fn hex_encode(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "-".to_string();
    }
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

fn os_hex(value: &OsStr) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hex_encode(value.as_bytes())
    }
    #[cfg(not(unix))]
    {
        // As recorded: a path from the root has no drive.
        let path = recorded::slashes(&value.to_string_lossy());
        hex_encode(path.find(":/tmp/").map_or(path.as_str(), |drive| &path[drive + 1..]).as_bytes())
    }
}

struct Script {
    oracle_input: String,
    rust_output: String,
    config: AudioConfiguration,
}

impl Script {
    fn new() -> Self {
        Script { oracle_input: String::new(), rust_output: String::new(), config: AudioConfiguration::default() }
    }

    fn reset(&mut self) {
        self.oracle_input.push_str("reset\n");
        self.rust_output.push_str("reset\n");
        self.config = AudioConfiguration::default();
    }

    fn option(&mut self, name: &str, value: &str) {
        writeln!(self.oracle_input, "option {} {}", hex_encode(name.as_bytes()), hex_encode(value.as_bytes())).unwrap();
        match self.config.set_option(name, value) {
            Ok(()) => self.rust_output.push_str("ok\n"),
            Err(error) => writeln!(self.rust_output, "err {}", hex_encode(error.message().as_bytes())).unwrap(),
        }
    }

    fn validate(&mut self) {
        self.oracle_input.push_str("validate\n");
        match self.config.validate() {
            Ok(()) => self.rust_output.push_str("ok\n"),
            Err(error) => writeln!(self.rust_output, "err {}", hex_encode(error.message().as_bytes())).unwrap(),
        }
    }

    fn args(&mut self) {
        self.oracle_input.push_str("args\n");
        match self.config.arguments() {
            Ok(arguments) => {
                self.rust_output.push_str("args");
                for argument in arguments {
                    write!(self.rust_output, " {}", os_hex(argument.as_os_str())).unwrap();
                }
                self.rust_output.push('\n');
            }
            Err(error) => writeln!(self.rust_output, "err {}", hex_encode(error.message().as_bytes())).unwrap(),
        }
    }

    fn dump(&mut self) {
        self.oracle_input.push_str("dump\n");
        let config = &self.config;
        write!(self.rust_output, "dump {} {}", hex_encode(config.input_device.as_bytes()), hex_encode(config.output_device.as_bytes())).unwrap();
        for values in [&config.inputs, &config.outputs] {
            write!(self.rust_output, " {}", values.len()).unwrap();
            for value in values {
                write!(self.rust_output, " {value}").unwrap();
            }
        }
        write!(self.rust_output, " {} {} {} {}", u8::from(config.explicit_outputs), config.buffer_frames, config.device_channels, config.sample_rate).unwrap();
        for value in [&config.panel_device, &config.panel_map, &config.keyboard_device] {
            write!(self.rust_output, " {}", hex_encode(value.as_bytes())).unwrap();
        }
        write!(self.rust_output, " {}", u8::from(config.keyboard_local_off)).unwrap();
        write!(self.rust_output, " {}", hex_encode(config.input_keys.as_bytes())).unwrap();
        write!(self.rust_output, " {}", config.input_key_map.len()).unwrap();
        for (code, function) in &config.input_key_map {
            write!(self.rust_output, " {code} {}", hex_encode(function.as_bytes())).unwrap();
        }
        write!(self.rust_output, " {}", hex_encode(config.profile.as_bytes())).unwrap();
        write!(self.rust_output, " {}", config.controllers.len()).unwrap();
        for controller in &config.controllers {
            write!(self.rust_output, " {}", os_hex(controller.as_os_str())).unwrap();
        }
        writeln!(self.rust_output, " {}", u8::from(config.null_device)).unwrap();
    }

    fn parse_channels(&mut self, text: &str) {
        writeln!(self.oracle_input, "parse-channels {}", hex_encode(text.as_bytes())).unwrap();
        match AudioConfiguration::parse_channels(text) {
            Ok(values) => {
                write!(self.rust_output, "ok {}", values.len()).unwrap();
                for value in values {
                    write!(self.rust_output, " {value}").unwrap();
                }
                self.rust_output.push('\n');
            }
            Err(error) => writeln!(self.rust_output, "err {}", hex_encode(error.message().as_bytes())).unwrap(),
        }
    }

    fn parse_key_map(&mut self, text: &str) {
        writeln!(self.oracle_input, "parse-key-map {}", hex_encode(text.as_bytes())).unwrap();
        match AudioConfiguration::parse_key_map(text) {
            Ok(values) => {
                write!(self.rust_output, "ok {}", values.len()).unwrap();
                for (code, function) in values {
                    write!(self.rust_output, " {code} {}", hex_encode(function.as_bytes())).unwrap();
                }
                self.rust_output.push('\n');
            }
            Err(error) => writeln!(self.rust_output, "err {}", hex_encode(error.message().as_bytes())).unwrap(),
        }
    }

    fn number(&mut self, low: u32, high: u32, value: &str) {
        writeln!(self.oracle_input, "number {low} {high} {}", hex_encode(value.as_bytes())).unwrap();
        match AudioConfiguration::number(value, low, high, "number error") {
            Ok(number) => writeln!(self.rust_output, "ok {number}").unwrap(),
            Err(error) => writeln!(self.rust_output, "err {}", hex_encode(error.message().as_bytes())).unwrap(),
        }
    }

    fn is_option(&mut self, name: &str) {
        writeln!(self.oracle_input, "is-option {}", hex_encode(name.as_bytes())).unwrap();
        writeln!(self.rust_output, "{}", u8::from(AudioConfiguration::is_option(name))).unwrap();
    }

    fn compare(self, name: &str) {
        let mut input = self.oracle_input;
        input.push_str("exit\n");
        let expected = run_oracle(input.as_bytes());
        assert!(expected == self.rust_output, "{name}:\n--- C++\n{expected}\n--- Rust\n{}", self.rust_output);
    }
}

#[test]
fn options_validation_and_arguments_match_the_cpp() {
    let mut script = Script::new();
    for (name, value) in [
        ("--audio-inputs", "4,1,0"),
        ("--audio-outputs", "7,6"),
        ("--input-device", "Interface"),
        ("--output-device", "hw:1,0"),
        ("--buffer-frames", "16"),
        ("--device-channels", "16"),
        ("--sample-rate", "96000"),
        ("--panel-device", "panel"),
        ("--panel-map", "map"),
        ("--keyboard-device", "keys"),
        ("--keyboard-local", "off"),
        ("--input-keys", "gpio-keys"),
        ("--input-key-map", "157=write,139=menu,152=tempo"),
        ("--device-profile", "fantom-07"),
        ("--controller", "relative/controller.json"),
        ("--audio", "null"),
    ] {
        script.option(name, value);
    }
    script.dump();
    script.validate();
    script.args();
    script.reset();
    for (name, value) in
        [("--audio-inputs", "255"), ("--audio-outputs", "255"), ("--buffer-frames", "8192"), ("--device-channels", "256"), ("--sample-rate", "384000")]
    {
        script.option(name, value);
    }
    script.dump();
    script.validate();
    script.args();
    script.reset();
    for (name, value) in [("--audio-inputs", "0"), ("--audio-outputs", "0"), ("--buffer-frames", "16"), ("--device-channels", "1"), ("--sample-rate", "8000")] {
        script.option(name, value);
    }
    script.dump();
    script.validate();
    script.args();

    for (name, value) in [
        ("--audio-inputs", ""),
        ("--audio-inputs", "1,"),
        ("--audio-outputs", "none"),
        ("--keyboard-local", "on"),
        ("--keyboard-local", "OFF"),
        ("--audio", "NULL"),
        ("--buffer-frames", "15"),
        ("--buffer-frames", "8193"),
        ("--device-channels", "0"),
        ("--device-channels", "257"),
        ("--sample-rate", "7999"),
        ("--sample-rate", "384001"),
        ("--input-key-map", "139=a,139=b"),
        ("--unknown", "value"),
        ("--input-device", "bad\0name"),
    ] {
        script.reset();
        script.option(name, value);
        script.validate();
        script.args();
    }
    for (name, value) in
        [("--panel-device", "panel"), ("--panel-map", "map"), ("--keyboard-local", "off"), ("--input-keys", "gpio-keys"), ("--input-key-map", "139=menu")]
    {
        script.reset();
        script.option(name, value);
        script.validate();
        script.args();
    }
    script.compare("options, validation and arguments");
}

#[test]
fn controller_paths_match_the_cpp_lexically() {
    let mut script = Script::new();
    for value in ["./controller.json", "relative//controller.json", "../controller.json", "/tmp//./controller.json"] {
        script.reset();
        script.option("--controller", value);
        script.dump();
        script.validate();
        script.args();
    }
    script.compare("controller paths preserve C++ lexical components and separators");
}

#[test]
fn parsers_numbers_and_option_names_match_the_cpp() {
    let mut script = Script::new();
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
    ] {
        script.parse_channels(text);
    }
    for text in [
        "",
        "139",
        "139=",
        "768=x",
        "139=a,139=b",
        "139=a,",
        ",139=a",
        "139=a,,140=b",
        "-1=x",
        "1.0=x",
        "01=x",
        "0=x",
        "767=a=b",
        "139=a=b",
        "157=write,139=menu,152=tempo",
        "139= ",
        "139=a\0b",
    ] {
        script.parse_key_map(text);
    }
    for (low, high, value) in [
        (0, 0, "0"),
        (0, 0, "1"),
        (16, 8192, "16"),
        (16, 8192, "8192"),
        (16, 8192, "15"),
        (16, 8192, "8193"),
        (8000, 384000, "8000"),
        (8000, 384000, "384000"),
        (8000, 384000, "7999"),
        (8000, 384000, "384001"),
        (0, u32::MAX, "4294967295"),
        (0, u32::MAX, "4294967296"),
        (0, u32::MAX, "+1"),
        (0, u32::MAX, " 1"),
        (0, u32::MAX, "01"),
        (0, u32::MAX, "1.0"),
        (0, u32::MAX, ""),
        (0, u32::MAX, "\0"),
    ] {
        script.number(low, high, value);
    }
    for name in [
        "--audio-inputs",
        "--audio-outputs",
        "--input-device",
        "--output-device",
        "--buffer-frames",
        "--device-channels",
        "--sample-rate",
        "--panel-device",
        "--panel-map",
        "--keyboard-device",
        "--keyboard-local",
        "--input-keys",
        "--input-key-map",
        "--device-profile",
        "--controller",
        "--audio",
        "--AUDIO",
        "",
        "audio",
    ] {
        script.is_option(name);
    }
    script.compare("parsers, numbers and option names");
}

#[test]
fn rust_only_hostile_configuration_is_an_error_not_a_panic() {
    assert_eq!(AudioConfiguration::parse_channels("").err(), Some(ConfigError::EmptyOrIncomplete));
    let config = AudioConfiguration { input_device: "bad\0name".to_string(), ..AudioConfiguration::default() };
    assert!(config.validate().is_err());
    assert!(config.arguments().is_err());
    let config = AudioConfiguration { outputs: vec![u32::MAX], explicit_outputs: true, ..AudioConfiguration::default() };
    assert!(config.validate().is_err());
    let config = AudioConfiguration { panel_device: "panel".to_string(), ..AudioConfiguration::default() };
    assert!(config.validate().is_err());
    let config = AudioConfiguration { keyboard_local_off: true, ..AudioConfiguration::default() };
    assert!(config.validate().is_err());
    let config = AudioConfiguration { input_keys: "keys".to_string(), ..AudioConfiguration::default() };
    assert!(config.validate().is_err());
    for value in ["", "\0", "bad\0value"] {
        assert!(AudioConfiguration::default().set_option("--input-device", value).is_err());
    }
    assert!(AudioConfiguration::parse_key_map("").is_err());
    assert!(AudioConfiguration::parse_key_map("139=a,").is_err());
    assert!(AudioConfiguration::number("4294967296", 0, u32::MAX, "number error").is_err());
}

// --usb-audio is not the C++'s, so nothing is recorded for it.
#[test]
fn a_computers_usb_audio_is_an_option_and_a_port_after_the_devices_inputs() {
    let mut config = AudioConfiguration::default();
    assert!(AudioConfiguration::is_option("--usb-audio") && config.usb_audio.is_empty());
    for bad in ["", "\0", "bad\0value"] {
        assert!(config.set_option("--usb-audio", bad).is_err());
    }
    config.set_option("--usb-audio", "hw:3,0").unwrap();
    assert_eq!(config.arguments().unwrap(), ["--usb-audio", "hw:3,0"].map(std::ffi::OsString::from));
    let ports = |config: &AudioConfiguration| ChannelMap::new(config.clone(), 128).unwrap().layout().inputs.iter().map(|p| (p.id, p.channels)).collect::<Vec<_>>();
    assert_eq!(ports(&config), [(USB_PORT, 2)]);
    config.inputs = vec![0, 1, 2];
    assert_eq!(ports(&config), [(0, 3), (USB_PORT, 2)]);
    config.inputs = (0..254).collect();
    assert!(config.validate().is_ok());
    config.inputs = (0..255).collect();
    assert!(config.validate().is_err(), "more than the graph takes, with the two");
    config.usb_audio.clear();
    assert!(config.validate().is_ok());
    config.usb_audio = "bad\0name".into();
    assert!(config.validate().is_err() && config.arguments().is_err());
}

#[test]
fn the_output_to_a_computer_is_an_option_and_no_port_of_the_graph() {
    let mut config = AudioConfiguration::default();
    assert!(AudioConfiguration::is_option("--usb-audio-out") && config.usb_audio_out.is_empty());
    for bad in ["", "\0", "bad\0value"] {
        assert!(config.set_option("--usb-audio-out", bad).is_err());
    }
    config.set_option("--usb-audio-out", "hw:3,0").unwrap();
    assert_eq!(config.arguments().unwrap(), ["--usb-audio-out", "hw:3,0"].map(std::ffi::OsString::from));
    let layout = ChannelMap::new(config.clone(), 128).unwrap().layout();
    assert!(layout.inputs.is_empty() && layout.outputs.len() == 1, "it takes from the outputs; it adds none");
    config.usb_audio_out = "bad\0name".into();
    assert!(config.validate().is_err() && config.arguments().is_err());
}
