// SPDX-License-Identifier: AGPL-3.0-or-later
// The hand-picked mistakes of hosts/common/tests/profile.cpp on the shipped FANTOM-07 profile: each one changed on its own is refused,
// and the unchanged profile, and the changes that are allowed, are read. (The generic mistakes are in profile_differential.rs.)
use oscairn_hosts_common::profile::Profile;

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

#[test]
fn two_systems_to_swap_between_and_one_to_update_in_place() {
    let ab = changed("\"update\": \"bundle-swap\"", "\"update\": \"ab\"");
    assert!(Profile::parse(&ab).is_ok(), "ab with room for two systems");
    assert!(Profile::parse(&ab.replacen("\"systems\": 2", "\"systems\": 1", 1)).is_err(), "ab with room for one");
}
