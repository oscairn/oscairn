// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell as a DAW plugin's editor (#954, #969): one Performance, so the standalone app's screens are not gone to, quick
//! settings are the plugin's own (all notes off, the output level, a failed plugin), the DAW sets the tempo, and Back on
//! Play is Play's own.

use super::*;
use crate::shell::Screen as S;
use crate::{Bar, MenuState, PlayState, TempoState};
use std::time::Duration;

fn embedded(name: &str) -> Fixture {
    with_profile(name, false)
}

/// The Oscairn-shell standalone (RFC 0048 step 11): embedded, pinned to its one plugin.
fn standalone(name: &str) -> Fixture {
    with_profile(name, true)
}

fn with_profile(name: &str, standalone: bool) -> Fixture {
    let mut profile = crate::profile::Profile::load(None).unwrap();
    (profile.audio_fixed, profile.on_screen_keyboard, profile.embedded, profile.standalone) = (!standalone, true, true, standalone);
    let _shared_file = ROUTING_FILE.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = Fixture::with(name, &profile);
    f.engine.answer(); // session.hello
    f.pump();
    shell::goto(S::Play); // as embed.rs opens it
    serve(&mut f);
    f
}

fn serve(f: &mut Fixture) {
    f.drain();
    let graph = super::part::part_graph();
    while let Some(r) = f.engine.try_request(Duration::from_millis(60)) {
        let result = match r["method"].as_str().unwrap_or_default() {
            "graph.get" => graph.clone(),
            "transport.get" => json!({"tempo": 120.0, "playing": false, "clockSource": "internal"}),
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
        f.drain();
    }
    f.screen.frame();
}

#[test]
fn a_daw_editor_is_a_thin_wrapper() {
    let mut f = embedded("embedded-thin");
    let ui = f.screen.ui.clone_strong();
    assert_eq!(ui.get_screen(), S::Play as i32);
    for screen in [S::Home, S::Setlist, S::Recorder, S::Settings] {
        shell::goto(screen);
        serve(&mut f);
        assert_eq!(ui.get_screen(), S::Play as i32, "{screen:?} is the standalone app's");
    }
    shell::goto(S::Library);
    serve(&mut f);
    assert_eq!(ui.get_screen(), S::Library as i32, "the Library is the editor's");
    shell::goto(S::Play);
    serve(&mut f);
    ui.global::<Bar>().invoke_quick_tapped();
    f.screen.frame();
    shell::knobs_again();
    f.screen.frame();
    let rows: Vec<String> = ui.global::<MenuState>().get_rows().iter().map(|r| r.label.to_string()).collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[0] == "All notes off" && rows[1].starts_with("Output level"), "{rows:?}");
    shell::act(Action::Cancel(None));
    ui.global::<Bar>().invoke_tempo_tapped();
    assert!(!ui.global::<TempoState>().get_open(), "the DAW sets the tempo");
}

// Back on Play ends a change of the master's level: Play is the root, so nothing else does (#969).
#[test]
fn back_on_play_ends_a_master_change() {
    let mut f = embedded("embedded-back");
    let ui = f.screen.ui.clone_strong();
    shell::act(Action::Move { pane: Some(1), by: 1 });
    for _ in 0..8 {
        if ui.global::<PlayState>().get_master().cursor {
            break;
        }
        shell::act(Action::Move { pane: Some(1), by: 1 });
    }
    assert!(ui.global::<PlayState>().get_master().cursor, "the dial reaches the master");
    shell::act(Action::Confirm(None));
    assert!(ui.global::<PlayState>().get_master().editing);
    shell::act(Action::Cancel(None));
    serve(&mut f);
    assert!(!ui.global::<PlayState>().get_master().editing, "Back ends it");
    assert_eq!(ui.get_screen(), S::Play as i32);
}

// The standalone (RFC 0048 step 11, #402) opens on its plugin's own page, not Play, and is pinned to it: Part Edit has no
// "+ Add" and the Parts list adds no part or bus.
#[test]
fn a_standalone_opens_on_its_plugin_and_is_pinned_to_it() {
    let mut f = standalone("standalone-pinned");
    let ui = f.screen.ui.clone_strong();
    assert_eq!(ui.get_screen(), S::Params as i32, "the plugin's own page");
    let tiles: Vec<String> = ui.global::<crate::EditState>().get_tiles().iter().map(|t| t.name.to_string()).collect();
    assert!(tiles.iter().any(|t| t == "Rhodes") && !tiles.iter().any(|t| t == "+ Add"), "{tiles:?}");
    shell::goto(S::Parts);
    serve(&mut f);
    let tools: Vec<String> = ui.global::<crate::PartsState>().get_tools().iter().map(|t| t.label.to_string()).collect();
    assert!(tools.iter().any(|t| t == "Mixer") && !tools.iter().any(|t| t == "+ Part" || t == "+ Bus"), "{tools:?}");
    // Play again, as Back leaves the page: the plugin's page is not forced a second time.
    shell::goto(S::Play);
    serve(&mut f);
    assert_eq!(ui.get_screen(), S::Play as i32);
}

// A DAW's editor stays on Play and keeps "+ Add": only the standalone is pinned.
#[test]
fn a_daw_editor_is_not_pinned() {
    let mut f = embedded("embedded-unpinned");
    let ui = f.screen.ui.clone_strong();
    assert_eq!(ui.get_screen(), S::Play as i32);
    shell::goto(S::Parts);
    serve(&mut f);
    let tools: Vec<String> = ui.global::<crate::PartsState>().get_tools().iter().map(|t| t.label.to_string()).collect();
    assert!(tools.iter().any(|t| t == "+ Part"), "{tools:?}");
}

// The standalone has no DAW to own its devices: quick settings lead to Settings' Audio and MIDI pages, and those alone.
#[test]
fn a_standalone_has_its_audio_and_midi_settings() {
    let mut f = standalone("standalone-settings");
    let ui = f.screen.ui.clone_strong();
    shell::goto(S::Play);
    serve(&mut f);
    ui.global::<Bar>().invoke_quick_tapped();
    f.screen.frame();
    shell::knobs_again();
    f.screen.frame();
    let rows: Vec<String> = ui.global::<MenuState>().get_rows().iter().map(|r| r.label.to_string()).collect();
    assert!(rows.iter().any(|r| r == "Audio settings") && rows.iter().any(|r| r == "MIDI and controllers"), "{rows:?}");
    super::setlist_manage::choose(&mut f, "Audio settings");
    serve(&mut f);
    assert_eq!((ui.get_screen(), title(&ui)), (S::Settings as i32, "Settings › Audio".into()));
    let pages = shell::settings_pages();
    assert_eq!(pages, [crate::settings_app::Id::Controllers, crate::settings_app::Id::Audio], "nothing of a whole Oscairn");
}
