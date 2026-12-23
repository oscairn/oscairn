// SPDX-License-Identifier: AGPL-3.0-or-later
//! Model item references a plugin lists as its optional dependencies (RFC 0052 item 3), ported from
//! core/control/tests/dependencies.cpp: a Performance saves 4096 of them and refuses 4097, malformed ones are refused, and a Sound
//! writes its two and loads again.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;
use common::{fixture_env, fixtures, Home};
use oscairn_control::session::{ChainPlace, PartInput};
use oscairn_control::Session;
use std::fs;

const SAMPLE: &str = "org.oscairn.test.sample-fixture";

fn refs(count: usize) -> String {
    (0..count).map(|i| format!("org.example.model:{i:064}")).collect::<Vec<_>>().join(",")
}

/// A Session whose fixture plugin, started with `references`, is on the graph (and in a part if asked).
fn with_fixture(fixture: &str, references: &str, part: bool) -> (Session, u32) {
    fixture_env("OSCAIRN_SAMPLE_FIXTURE_LIBRARY", None);
    fixture_env("OSCAIRN_SAMPLE_FIXTURE_REFS", Some(references));
    fixture_env("OSCAIRN_SAMPLE_FIXTURE_OPTIONAL", Some("1"));
    let mut s = Session::new(48000.0, 64).unwrap();
    let node = s.add("models", fixture, SAMPLE).unwrap();
    fixture_env("OSCAIRN_SAMPLE_FIXTURE_REFS", None);
    fixture_env("OSCAIRN_SAMPLE_FIXTURE_OPTIONAL", None);
    let id = if part {
        let id = s.add_part("Keys", PartInput::default(), None).unwrap();
        s.insert_into_part(id, 0, node, ChainPlace::default()).unwrap();
        id
    } else {
        0
    };
    s.commit().unwrap();
    (s, id)
}

#[test]
fn a_save_holds_4096_model_references_and_no_more() {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_INSTRUMENT"]) else { return };
    let home = Home::new("dependencies-cap").unwrap();
    let entry = r#""type":"org.example.model""#;
    let (mut s, _) = with_fixture(&fixture, &refs(4096), false);
    let saved = home.path("save-4096");
    s.save_performance(&saved).unwrap();
    assert_eq!(fs::read_to_string(format!("{saved}/performance.json")).unwrap().matches(entry).count(), 4096, "the 4096-entry save writes every item");

    let (mut s, _) = with_fixture(&fixture, &refs(4097), false);
    let refused = home.path("save-4097");
    let why = s.save_performance(&refused).unwrap_err();
    assert!(why.contains("too many model item dependencies"), "{why}");
    assert!(!std::path::Path::new(&format!("{refused}/performance.json")).exists(), "the 4097-entry save publishes no manifest");
}

#[test]
fn a_malformed_model_reference_is_refused_at_the_save() {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_INSTRUMENT"]) else { return };
    let home = Home::new("dependencies-malformed").unwrap();
    let malformed = [
        "org..model:a".to_owned(),
        "Org.model:a".into(),
        "org.example/model:a".into(),
        "org.model.:a".into(),
        format!("{}.model:a", "a".repeat(124)),
        format!("org.example.model:{}", "a".repeat(65)),
        "org.example.model:".into(),
    ];
    for (i, reference) in malformed.iter().enumerate() {
        let (mut s, _) = with_fixture(&fixture, reference, false);
        let why = s.save_performance(&home.path(&format!("invalid-{i}"))).unwrap_err();
        assert!(why.contains("invalid model item reference"), "malformed item reference was saved: {reference}: {why}");
    }
}

#[test]
fn a_sound_writes_its_model_references_and_loads() {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_INSTRUMENT"]) else { return };
    let home = Home::new("dependencies-sound").unwrap();
    let (mut s, part) = with_fixture(&fixture, &refs(2), true);
    let sound = s.save_part_as_sound(part, "Models", false).unwrap();
    assert!(!sound.id.is_empty(), "the Sound with model references is saved");
    let manifest = fs::read_to_string(home.0.join("home/Sounds/Models.osound/sound.json")).unwrap();
    assert_eq!(manifest.matches(r#""type":"org.example.model""#).count(), 2, "the Sound writes both model references");
    let other = s.add_part("Other", PartInput::default(), None).unwrap();
    s.commit().unwrap();
    s.load_sound(other, &sound.id).unwrap();
}
