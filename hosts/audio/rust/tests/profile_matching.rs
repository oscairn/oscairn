// SPDX-License-Identifier: AGPL-3.0-or-later
//! The controller profiles' hand-picked cases of hosts/common/tests/profile.cpp: the built-in SMK-37 Elite and MODX M, ports matched by
//! name, two profiles for one unit, and identical controllers. The expected values are the C++ test's.

use oscairn_audio_host::profile::{controller_profiles, ignored_inputs, match_ports, parse_profile, profile_of, profiles_for, PortMatch, Profile, ProfileChoices};

fn names(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn choices(list: &[(&str, &[&str])]) -> ProfileChoices {
    list.iter().map(|(name, ids)| ((*name).to_string(), names(ids))).collect()
}

fn found(input: usize, profile: usize, port: i32) -> PortMatch {
    PortMatch { input, profile, port }
}

fn stock() -> String {
    include_str!("../../../common/profiles/smk37-elite.json").to_string()
}

fn matched(controllers: &[Profile], inputs: &[&str], protocol: &str) -> Vec<PortMatch> {
    match_ports(controllers, &names(inputs), protocol, &ProfileChoices::new())
}

#[test]
fn the_built_in_controllers_are_read_as_the_cpp_reads_them() {
    let controllers = controller_profiles(&[]).unwrap();
    assert_eq!(controllers.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["modx-m-usb", "smk37-elite"]);
    let smk = &controllers[1];
    assert!(smk.controller());
    assert_eq!(smk.midi.ports.len(), 3);
    assert!(smk.midi.ports[0].name == "SMK-37 Elite -Master" && smk.midi.ports[1].ignore && smk.midi.ports[2].protocol == "mackie");
    let knobs = &smk.controls[4];
    assert!(knobs.kind == "knobs" && knobs.count == 8 && knobs.target == "banks");
    assert_eq!(knobs.midi.channels, [6, 6, 6, 6, 6, 6, 1, 1]);
    assert_eq!(knobs.midi.cc.len(), 8);
    assert_eq!(knobs.midi.cc[6], 38);
    assert!(knobs.midi.encodings[0] == "absolute" && knobs.midi.encodings[6] == "steps");
    assert!(knobs.midi.steps[6] == [69, 1] && knobs.midi.steps[0] == [0, 0]);
    assert!(smk.controls[2].midi.pitch_bend && smk.controls[3].midi.cc == [1] && smk.controls[5].target == "partLevels");
    assert!(smk.controls[1].midi.notes.len() == 16 && smk.controls[1].midi.channel == 2);
    let usb = &controllers[0];
    assert!(usb.midi.ports.len() == 2 && usb.midi.ports[1].protocol == "mackie" && usb.controls[4].rows.len() == 2);
    assert!(usb.controls[4].midi.cc.len() == 8 && usb.controls[6].target == "scenes");
    // Unconfirmed, so off: no built-in controller takes values back or has a display.
    for controller in &controllers {
        assert!(controller.controls.iter().all(|control| !control.midi.feedback), "{}", controller.id);
        assert!(controller.midi.ports.iter().all(|port| !port.display), "{}", controller.id);
    }
}

#[test]
fn ports_are_matched_by_name_ignoring_case_the_nth_by_index() {
    let controllers = controller_profiles(&[]).unwrap();
    // The SMK-37 Elite's inputs as macOS lists them.
    let listed = ["IAC Bus 1", "MODX M Port1", "SMK-37 Elite -Private", "smk-37 elite -master", "MODX M Port2", "SMK-37 Elite -MCP"];
    assert_eq!(matched(&controllers, &listed, "midi"), [found(1, 0, 1), found(3, 1, 1)]);
    assert_eq!(matched(&controllers, &listed, "mackie"), [found(4, 0, 2), found(5, 1, 3)]);
    let none = ProfileChoices::new();
    assert_eq!(ignored_inputs(&controllers, &names(&["IAC Bus 1", "SMK-37 Elite -Private", "SMK-37 Elite -Master"]), &none), ["SMK-37 Elite -Private"]);
    assert!(ignored_inputs(&controllers, &names(&["SMK-37 Elite -Master"]), &none).is_empty());
    assert!(matched(&controllers, &["Keystation 49"], "midi").is_empty());
}

#[test]
fn two_profiles_for_one_unit_the_first_by_id_until_the_musician_chooses() {
    let controllers = controller_profiles(&[]).unwrap();
    let smk = controllers[1].clone();
    let custom = parse_profile(&stock().replace("\"id\": \"smk37-elite\"", "\"id\": \"smk37-elite-custom\"").replace("\"ignore\": true", "\"ignore\": false")).unwrap();
    let both = [smk, custom];
    let inputs = names(&["SMK-37 Elite -Private", "SMK-37 Elite -Master"]);
    let none = ProfileChoices::new();
    assert_eq!(profiles_for(&both, &inputs, 1), [0, 1]);
    assert_eq!(profile_of(&both, &inputs, 1, &none), 0);
    assert_eq!(match_ports(&both, &inputs, "midi", &none), [found(1, 0, 1)]);
    let chosen = choices(&[("SMK-37 Elite -Master", &["smk37-elite-custom"]), ("SMK-37 Elite -Private", &["smk37-elite-custom"])]);
    assert_eq!(profile_of(&both, &inputs, 1, &chosen), 1);
    let taken = match_ports(&both, &inputs, "midi", &chosen);
    assert!(taken.len() == 2 && taken[0].profile == 1 && taken[1].profile == 1, "{taken:?}");
    assert_eq!(ignored_inputs(&both, &inputs, &none), ["SMK-37 Elite -Private"]);
    assert!(ignored_inputs(&both, &inputs, &chosen).is_empty(), "its ports are not ignored where the stock profile's are");
    assert_eq!(profile_of(&both, &inputs, 1, &choices(&[("SMK-37 Elite -Master", &["nonesuch"])])), 0, "a choice that matches no longer falls back to the first");
    let nothing = choices(&[("SMK-37 Elite -Master", &[]), ("SMK-37 Elite -Private", &[])]);
    assert_eq!(profile_of(&both, &inputs, 1, &nothing), both.len());
    assert!(match_ports(&both, &inputs, "midi", &nothing).is_empty() && ignored_inputs(&both, &inputs, &nothing).is_empty(), "none chosen: no profile plays the port");
}

#[test]
fn identical_controllers_are_told_apart_by_every_input_of_a_ports_name() {
    let controllers = controller_profiles(&[]).unwrap();
    let (modx, smk) = (controllers[0].clone(), controllers[1].clone());
    let none = ProfileChoices::new();
    let two = ["SMK-37 Elite -Private", "SMK-37 Elite -Master", "SMK-37 Elite -MCP", "SMK-37 Elite -Private", "SMK-37 Elite -Master", "SMK-37 Elite -MCP"];
    let midi = matched(std::slice::from_ref(&smk), &two, "midi");
    assert_eq!(midi.iter().map(|m| (m.input, m.profile)).collect::<Vec<_>>(), [(1, 0), (4, 0)], "both -Master inputs are its port, neither dropped");
    assert_eq!(midi[0].port, midi[1].port);
    let mackie = matched(std::slice::from_ref(&smk), &two, "mackie");
    assert_eq!(mackie.iter().map(|m| m.input).collect::<Vec<_>>(), [2, 5], "both -MCP inputs read as Mackie Control");
    assert_eq!(ignored_inputs(std::slice::from_ref(&smk), &names(&two), &none), ["SMK-37 Elite -Private", "SMK-37 Elite -Private"]);
    assert_eq!(matched(std::slice::from_ref(&smk), &["SMK-37 Elite -Master"; 5], "midi").len(), 5, "any number of them");
    // A MODX M's two ports under one name: two units give each index twice, in turn.
    let modxes = ["MODX M Port1", "MODX M Port2", "MODX M Port1", "MODX M Port2"];
    let ports = matched(std::slice::from_ref(&modx), &modxes, "midi");
    let surfaces = matched(std::slice::from_ref(&modx), &modxes, "mackie");
    assert_eq!(ports.iter().map(|m| m.input).collect::<Vec<_>>(), [0, 2]);
    assert_eq!(surfaces.iter().map(|m| m.input).collect::<Vec<_>>(), [1, 3]);
    // The second set to channel 2: a profile of its own with those channels, both chosen for the name.
    let mut second = parse_profile(&stock().replace("\"id\": \"smk37-elite\"", "\"id\": \"smk37-elite-2\"")).unwrap();
    for control in &mut second.controls {
        if control.midi.channel != 0 {
            control.midi.channel = 2;
        }
        control.midi.channels.iter_mut().for_each(|channel| *channel = 2);
    }
    let pair = [smk.clone(), second];
    let each = choices(&[("SMK-37 Elite -Master", &["smk37-elite", "smk37-elite-2"])]);
    let bound = match_ports(&pair, &names(&two), "midi", &each);
    assert_eq!(bound.iter().map(|m| (m.input, m.profile)).collect::<Vec<_>>(), [(1, 0), (1, 1), (4, 0), (4, 1)]);
    // A port renamed (Audio MIDI Setup): the profile chosen for the new name plays it, as its midi port.
    let renamed = names(&["Left keyboard"]);
    assert!(match_ports(std::slice::from_ref(&smk), &renamed, "midi", &none).is_empty());
    let taken = match_ports(std::slice::from_ref(&smk), &renamed, "midi", &choices(&[("Left keyboard", &["smk37-elite"])]));
    assert_eq!(taken.len(), 1);
    let port = &smk.midi.ports[usize::try_from(taken[0].port - 1).unwrap()];
    assert!(port.protocol == "midi" && !port.ignore);
}
