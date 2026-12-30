// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the engine takes from a device profile (tests/full.json): its audio options and its environment, each unless it has its own.
//! One test, in a program of its own: the environment is the process's.

use oscairn_audio_host::channel_map::AudioConfiguration;
use oscairn_hosts_common::profile::Profile;
use oscairn_hosts_common::session_setup::apply_device_profile;
use std::path::Path;

const ENVIRONMENT: [(&str, &str); 13] = [
    ("RELIABILITY", "pass-through"),
    ("AUDIO_THREAD_CORES", "1,2"),
    ("WORKER_BUDGET_US", "2000"),
    ("WORKER_SPIN_US", "200"),
    ("WORKER_DEADLINE", "1"),
    ("DEADLINE_SLACK_US", "50"),
    ("PLUGIN_HOSTS", "3"),
    ("OWN_HOST", "org.a,org.b"),
    ("WORKERS", "pool"),
    ("WORKER_EXTRA_BLOCK", "org.a,org.b"),
    ("ENGINE_AUDIO_CORES", "3"),
    ("WORKER_AUDIO_CORES", "0,1"),
    ("MAX_STREAM_RINGS", "256"),
];

#[test]
fn the_engine_takes_the_profiles_options_and_environment_but_keeps_its_own() {
    let clear = || ENVIRONMENT.iter().for_each(|(name, _)| std::env::remove_var(format!("OSCAIRN_{name}")));
    let environment = || ENVIRONMENT.map(|(name, _)| std::env::var(format!("OSCAIRN_{name}")).unwrap_or_default());
    let mut profile = Profile::parse(include_str!("full.json")).unwrap();
    let applied = |profile: &Profile, options: &[(&str, &str)]| {
        let mut audio = AudioConfiguration::default();
        options.iter().for_each(|(name, value)| audio.set_option(name, value).unwrap());
        apply_device_profile(&mut audio, profile, Path::new("/opt/oscairn/bin/oscairn-engine")).unwrap();
        audio
    };

    clear();
    let audio = applied(&profile, &[]);
    assert_eq!((audio.output_device.as_str(), audio.outputs, audio.input_device.as_str(), audio.inputs), ("hw:2", vec![1, 0, 4, 5, 2], "hw:2", vec![6, 7])); // main first
    assert_eq!((audio.buffer_frames, audio.device_channels, audio.sample_rate), (64, 8, 96000));
    assert_eq!(environment(), ENVIRONMENT.map(|(_, value)| value.to_string()));
    if cfg!(feature = "roland-fantom0") {
        // The panel's map is beside the engine's bin folder, whose `..` is taken out.
        assert_eq!((audio.panel_device.as_str(), audio.panel_map.as_str()), ("/dev/p", "/opt/oscairn/share/oscairn/m.json"));
        assert_eq!((audio.keyboard_device.as_str(), audio.keyboard_local_off), ("/dev/k", true));
        assert_eq!(audio.input_keys, if cfg!(target_os = "linux") { "keys" } else { "" });
    } else {
        assert_eq!((audio.panel_device.as_str(), audio.keyboard_device.as_str(), audio.input_keys.as_str()), ("", "", ""));
    }

    clear();
    std::env::set_var("OSCAIRN_WORKERS", "mine");
    std::env::set_var("OSCAIRN_OWN_HOST", ""); // empty is set too
    let audio = applied(&profile, &[("--buffer-frames", "256"), ("--output-device", "mine")]);
    assert_eq!((audio.output_device.as_str(), audio.buffer_frames, audio.device_channels), ("mine", 256, 0));
    assert_eq!([&environment()[7], &environment()[8]], ["", "mine"]);

    // Uncapped (0) leaves OSCAIRN_MAX_STREAM_RINGS unset.
    clear();
    let mut uncapped = profile.clone();
    uncapped.compute.max_stream_rings = 0;
    applied(&uncapped, &[]);
    assert_eq!(std::env::var_os("OSCAIRN_MAX_STREAM_RINGS"), None);

    // A device image passes all of this itself.
    clear();
    profile.platform.runtime = "image".into();
    assert_eq!(applied(&profile, &[]).buffer_frames, 0);
    assert_eq!(environment(), [""; 13]);
}
