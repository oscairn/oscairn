// SPDX-License-Identifier: AGPL-3.0-or-later
// The hand-picked mistakes of hosts/common/tests/profile.cpp on the shipped FANTOM-07 profile: each one changed on its own is refused,
// and the unchanged profile, and the changes that are allowed, are read.
use oscairn_audio_host::channel_map::AudioConfiguration;
use oscairn_control::session::Session;
use oscairn_hosts_common::profile::Profile;
use oscairn_hosts_common::session_setup::{apply_device_profile, set_up_session};

const FANTOM: &str = include_str!("../../profiles/fantom-07.json");

fn changed(from: &str, to: &str) -> String {
    assert!(FANTOM.contains(from), "the profile no longer holds {from}");
    FANTOM.replacen(from, to, 1)
}

#[test]
fn each_hand_picked_mistake_in_the_fantom_07_profile_is_refused() {
    assert!(Profile::parse(FANTOM).is_ok());
    let mistakes = [
        ("\"roland-i2c-slave\"", "\"korg-serial\""),
        ("\"functions\": [\"pitchBend\"]", "\"functions\": [\"pitchBender\"]"),
        ("\"follows\": [\"wheel:1\", \"wheel:2\"]", "\"follows\": [\"wheel\", \"wheel:2\"]"),
        ("\"rest\": [0.5, 0]", "\"rest\": [0.5, 2]"),
        ("\"rest\": [0.5, 0]", "\"rest\": [0.5, 0, 0]"),
        ("\"/dev/i2c-slave-2\"", "\"i2c-slave-2\""),
        ("\"roland-bmc-stock\"", "\"roland-bmc\""),
        ("\"/dev/ttyGS0\"", "\"ttyGS0\""),
        ("\"device\": \"/dev/ttyGS0\"", "\"device\": \"/dev/ttyGS0\", \"map\": \"x\""),
        ("\"localOff\": true", "\"localOff\": 1"),
        ("\"edge\": \"bottom\"", "\"edge\": \"left\""),
        ("\"count\": 6, \"edge\"", "\"count\": 0, \"edge\""),
        ("\"count\": 6, \"edge\"", "\"count\": 33, \"edge\""),
        ("\"rolandNextBoot\": true", "\"rolandNextBoot\": 1"),
        ("\"method\": \"app-and-boot-hook\"", "\"method\": \"flash\""),
        ("\"update\": \"bundle-swap\"", "\"update\": \"ota\""),
        ("\"userData\": \"with-system\"", "\"userData\": \"elsewhere\""),
        ("\"systems\": 2", "\"systems\": 3"),
        ("\"systems\": 2", "\"systems\": 0"),
        (", \"userData\": \"with-system\"", ""),
        ("\"linux-input\"", "\"linux-hid\""),
        ("\"tempo\": 152", "\"tempo\": 139"),
        ("\"tempo\": 152", "\"tempo\": 768"),
        ("\"keys\": { \"write\": 157, \"menu\": 139, \"tempo\": 152 }", "\"keys\": {}"),
        ("\"diagonal\": 140", "\"diagonal\": 1.5"),
        ("\"theme\": \"oscairn-block\"", "\"theme\": \"../block\""),
        ("\"textEntry\": \"onScreen\"", "\"textEntry\": \"voice\""),
        ("\"textEntry\": \"onScreen\"", "\"textEntry\": \"onScreen\", \"ui\": \"juce\""),
    ];
    for (from, to) in mistakes {
        assert!(Profile::parse(&changed(from, to)).is_err(), "{from} -> {to} is read");
    }
}

/// Every section and field at once (full.json), at the last value its 4 cores and 4096 MiB allow and the first past them.
#[test]
fn limits_across_sections_are_kept() {
    let full = include_str!("full.json");
    for (from, last, past) in [
        ("\"realtimeCores\": 2", "\"realtimeCores\": 4", "\"realtimeCores\": 5"),
        ("\"audioThreadCores\": [1, 2]", "\"audioThreadCores\": [1, 3]", "\"audioThreadCores\": [1, 4]"),
        ("\"engineAudioCores\": [3]", "\"engineAudioCores\": [0]", "\"engineAudioCores\": [4]"),
        ("\"workerAudioCores\": [0, 1]", "\"workerAudioCores\": [0, 3]", "\"workerAudioCores\": [0, 4]"),
        ("\"performanceMemory\": 900", "\"performanceMemory\": 3796", "\"performanceMemory\": 3797"),
        ("\"frameRate\": 30", "\"frameRate\": 30, \"subWindows\": \"small\"", "\"frameRate\": 30, \"subWindows\": \"huge\""),
        ("\"frameRate\": 30", "\"frameRate\": 30, \"touchFeedback\": \"tint\"", "\"frameRate\": 30, \"touchFeedback\": \"glow\""),
        ("\"frameRate\": 30", "\"frameRate\": 30, \"reorderControl\": \"arrows\"", "\"frameRate\": 30, \"reorderControl\": \"swipe\""),
    ] {
        assert!(full.contains(from), "{from}");
        assert!(Profile::parse(&full.replacen(from, last, 1)).is_ok(), "{last} is refused");
        assert!(Profile::parse(&full.replacen(from, past, 1)).is_err(), "{past} is read");
    }
}

/// Cut off anywhere, or with any one value of another kind, a profile is refused, never a panic.
#[test]
fn a_damaged_profile_is_no_panic() {
    let full = include_str!("full.json");
    for (at, _) in full.char_indices() {
        assert!(Profile::parse(&full[..at]).is_err(), "cut at {at}");
    }
    for (at, _) in full.match_indices(": ") {
        for value in ["null, \"x\": ", "-1, \"x\": ", "1e300, \"x\": ", "\"a\\u0000b\", \"x\": ", "[[]], \"x\": ", "{}, \"x\": "] {
            // The old value goes to x, which is no field.
            assert!(Profile::parse(&format!("{}: {value}{}", &full[..at], &full[at + 2..])).is_err(), "{value} at {at}");
        }
    }
}

#[test]
fn every_built_in_profile_is_read() {
    for (id, json) in oscairn_audio_host::profile::BUILT_INS {
        assert_eq!(Profile::parse(json).map(|p| p.base.id).as_deref(), Ok(*id));
    }
}

#[test]
fn two_systems_to_swap_between_and_one_to_update_in_place() {
    let ab = changed("\"update\": \"bundle-swap\"", "\"update\": \"ab\"");
    assert!(Profile::parse(&ab).is_ok(), "ab with room for two systems");
    assert!(Profile::parse(&ab.replacen("\"systems\": 2", "\"systems\": 1", 1)).is_err(), "ab with room for one");
}

#[test]
fn a_computers_usb_audio_is_the_engines_unless_an_option_names_another() {
    let with = |input: &str| Profile::parse(&changed("\"audio\": {", &format!("\"audio\": {{ \"usbInput\": {input},")));
    let mut profile = with("\"hw:3,0\"").unwrap();
    profile.platform.runtime.clear(); // the engine applies a profile itself where no image's start script does
    let applied = |options: &[(&str, &str)]| {
        let mut audio = AudioConfiguration::default();
        options.iter().for_each(|(name, value)| audio.set_option(name, value).unwrap());
        apply_device_profile(&mut audio, &profile, std::path::Path::new("/none/oscairn-engine")).unwrap();
        (audio.usb_audio, audio.output_device)
    };
    assert_eq!(applied(&[]), ("hw:3,0".into(), "hw:1,0".into()));
    assert_eq!(applied(&[("--output-device", "mine")]), ("hw:3,0".into(), "mine".into()));
    assert_eq!(applied(&[("--usb-audio", "mine")]).0, "mine");
    for bad in ["\"\"", "3", "null", "\"a\\u0000b\""] {
        assert!(with(bad).is_err(), "{bad} is read");
    }
}

#[test]
fn the_output_to_a_computer_is_the_profiles_unless_an_option_names_another() {
    let with = |output: &str| Profile::parse(&changed("\"audio\": {", &format!("\"audio\": {{ \"usbOutput\": {output},")));
    let mut profile = with("\"hw:3,0\"").unwrap();
    profile.platform.runtime.clear();
    let applied = |options: &[(&str, &str)]| {
        let mut audio = AudioConfiguration::default();
        options.iter().for_each(|(name, value)| audio.set_option(name, value).unwrap());
        apply_device_profile(&mut audio, &profile, std::path::Path::new("/none/oscairn-engine")).unwrap();
        (audio.usb_audio_out, audio.usb_audio)
    };
    assert_eq!(applied(&[]), ("hw:3,0".into(), String::new()), "the output only, not an input");
    assert_eq!(applied(&[("--usb-audio-out", "mine")]).0, "mine");
    for bad in ["\"\"", "3", "null", "\"a\\u0000b\""] {
        assert!(with(bad).is_err(), "{bad} is read");
    }
}

/// #883: the A/D input is main in, opened on the link its outputs play through and offered as the engine's two inputs.
#[test]
fn the_fantoms_a_d_input_is_taken_from_its_audio_link() {
    let mut audio = AudioConfiguration::default();
    Profile::parse(FANTOM).unwrap().configure_audio(&mut audio).unwrap();
    assert_eq!((audio.input_device.as_str(), audio.inputs.as_slice()), ("hw:1,0", [0, 1].as_slice()));
    assert_eq!((audio.output_device.as_str(), audio.outputs.as_slice(), audio.device_channels), ("hw:1,0", [0, 1].as_slice(), 6));
}

/// A GPU to draw on (#911), which the C++ never knew: true, false, and nothing else.
#[test]
fn a_screens_gpu_is_true_or_false() {
    let read = |value: &str| Profile::parse(&changed("\"rotation\": 90", &format!("\"rotation\": 90, \"gpu\": {value}")));
    assert!(read("true").is_ok() && read("false").is_ok());
    assert!(read("1").is_err() && read("\"yes\"").is_err());
}

#[test]
fn a_profile_lowers_the_downloads_at_once_to_one_at_least() {
    let with = |repositories: &str| Profile::parse(&changed("\"audio\": {", &format!("\"repositories\": {repositories}, \"audio\": {{")));
    assert_eq!(with("{}").unwrap().downloads, 0, "the engine's own number");
    assert_eq!(with("{ \"downloads\": 1 }").unwrap().downloads, 1);
    assert_eq!(with("{ \"downloads\": 4 }").unwrap().downloads, 4);
    let mut session = Session::new(48000.0, 64).unwrap();
    set_up_session(&mut session, &with("{ \"downloads\": 2 }").unwrap(), 0).unwrap();
    assert_eq!(session.downloads_at_once(), 2, "the engine fetches as many as the profile says");
    for bad in ["0", "5", "-1", "1.5", "\"2\"", "true"] {
        assert!(with(&format!("{{ \"downloads\": {bad} }}")).is_err(), "{bad} is read");
    }
}

#[test]
fn max_stream_rings_is_optional_and_validated() {
    assert_eq!(Profile::parse(FANTOM).unwrap().compute.max_stream_rings, 256);
    assert_eq!(oscairn_hosts_common::desktop_profile::desktop_profile().compute.max_stream_rings, 0);
    let without = changed(", \"maxStreamRings\": 256", "");
    assert_eq!(Profile::parse(&without).unwrap().compute.max_stream_rings, 0);
    let with = |value: &str| Profile::parse(&changed("\"maxStreamRings\": 256", &format!("\"maxStreamRings\": {value}")));
    assert_eq!(with("0").unwrap().compute.max_stream_rings, 0);
    assert_eq!(with("128").unwrap().compute.max_stream_rings, 128);
    assert_eq!(with("65536").unwrap().compute.max_stream_rings, 65_536);
    for bad in ["-1", "65537", "1.5", "\"256\"", "true", "{}"] {
        assert!(with(bad).is_err(), "{bad} is read");
    }
}
