// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an arranger needs of the host (#848): one plugin's note ports and channels played by many parts, Sounds loaded into
//! some parts while the others play on, and what the plugin plays now told to a client. The requests of
//! docs/developing/arrangers.md run here as they are written there.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::session::{Assignment, AssignmentKind, Budget, ChainPlace, ControlGroup, DeviceRule, EndpointKind, InputKind, MidiEndpoint, NoteZone, PartInput, PartMidiOut, WireKind, DEVICE_RULE_KINDS};
use oscairn_control::{JsonRpc, Session};

const BLOCK: usize = 64;
const TRACKS: u16 = 8;
const PLUGINS: [&str; 2] = ["OSCAIRN_TEST_ARRANGER", "OSCAIRN_TEST_PLUGIN"];

fn placed(s: &mut Session, name: &str, path: &str, input: PartInput) -> Res<u32> {
    let node = s.add(name, path, "")?;
    let part = s.add_part(name, input, None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    Ok(part)
}
/// The notes `part`'s plugins send, on these ports (0: every one) and channels.
fn from(part: u32, ports: u16, channels: u16) -> PartInput {
    PartInput { part, zones: vec![NoteZone { ports, channels, ..NoteZone::default() }], ..PartInput::default() }
}
/// An arranger's part and `tracks` parts on its ports, each at a level of its own.
fn band(s: &mut Session, arranger: &str, synth: &str, tracks: u16) -> Res<(u32, Vec<u32>)> {
    let style = placed(s, "Style", arranger, PartInput::default())?;
    let mut parts = Vec::new();
    for t in 0..tracks {
        parts.push(placed(s, &format!("Track {}", t + 1), synth, from(style, 1 << t, 0xffff))?);
        s.set_part_level(parts[usize::from(t)], 0.1 * f64::from(t + 1), false)?;
    }
    s.commit()?;
    Ok((style, parts))
}
/// Keys down and up over some blocks, the same each time; the sound of them all.
fn phrase(s: &mut Rig, blocks: usize) -> Res<Vec<f32>> {
    let mut sound = Vec::new();
    for at in 0..blocks {
        for &(when, on, key) in &[(1, true, 48), (3, true, 55), (20, false, 48), (22, true, 50), (40, false, 55), (60, false, 50)] {
            if at == when {
                s.note(on, key, if on { 0.8 } else { 0.0 }, 0)?;
            }
        }
        let (l, r) = block(s, BLOCK)?;
        sound.extend(l);
        sound.extend(r);
    }
    Ok(sound)
}
fn call(rpc: &mut JsonRpc, s: &mut Session, method: &str, params: &str) -> Res<Value> {
    result(method, &ask(rpc, s, method, params))
}

/// Eight parts, each on a port of one arranger, sound sample for sample as eight parts the keyboard plays with the notes the
/// arranger sends each, in every placement; `block` fails if the audio side allocates.
#[test]
fn one_plugin_plays_a_part_from_each_of_its_ports() -> Res {
    let Some([arranger, synth]) = fixtures(PLUGINS) else { return Ok(()) };
    let _home = Home::new("arranger-ports")?;
    for (label, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut s = session(BLOCK)?;
        band(&mut s, &arranger, &synth, TRACKS)?;
        let mut direct = session(BLOCK)?;
        for t in 0..TRACKS {
            let zones = vec![NoteZone { transpose: t as i8, ..NoteZone::default() }];
            let part = placed(&mut direct, &format!("Track {}", t + 1), &synth, PartInput { zones, ..PartInput::default() })?;
            direct.set_part_level(part, 0.1 * f64::from(t + 1), false)?;
        }
        direct.commit()?;
        let (heard, expected) = (phrase(&mut s, 120)?, phrase(&mut direct, 120)?);
        assert!(peak(&expected) > 0.0, "{label}: there is sound");
        assert!(heard == expected, "{label}: each part plays its own port's notes, at their samples");
    }
    place("", 0);
    Ok(())
}

/// A plugin with one note port tells its tracks apart by channel: a part on one channel sounds as if the other track were off.
#[test]
fn a_part_takes_one_channel_of_a_plugin() -> Res {
    let Some([sequencer, synth]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("arranger-channels")?;
    place("", 0);
    const MUTE: [u32; 2] = [11, 21]; // test_sequencer.h's mute(track), whose channel is the track's number
    let mut sounds = Vec::new();
    for (channels, muted) in [(1u16, [0.0, 0.0]), (0xffff, [0.0, 1.0]), (2, [0.0, 0.0]), (0xffff, [1.0, 0.0])] {
        let mut s = session(BLOCK)?;
        let style = placed(&mut s, "Style", &sequencer, PartInput { kind: InputKind::None, ..PartInput::default() })?;
        placed(&mut s, "Track", &synth, from(style, 0, channels))?;
        s.commit()?;
        let node = node(&s, "Style")?;
        for (param, value) in MUTE.into_iter().zip(muted) {
            s.set_parameter(node, param, value)?;
        }
        blocks(&mut s, BLOCK, 2)?;
        s.set_playing(true);
        let mut sound = Vec::new();
        for _ in 0..600 {
            sound.extend(block(&mut s, BLOCK)?.0);
        }
        assert!(peak(&sound) > 0.0, "channels {channels}, muted {muted:?}: there is sound");
        sounds.push(sound);
    }
    assert!(sounds[0] == sounds[1] && sounds[2] == sounds[3], "a channel's part plays that track alone");
    assert!(sounds[0] != sounds[2], "the tracks differ");
    Ok(())
}

/// Saved, opened again and imported, the parts still play from their arranger; without it they play nothing, never the
/// keyboard; and parts cannot play each other in a circle.
#[test]
fn a_part_keeps_the_part_it_plays_from() -> Res {
    let Some([arranger, synth]) = fixtures(PLUGINS) else { return Ok(()) };
    let home = Home::new("arranger-saved")?;
    let [arranger, synth] = bundle(&home, [arranger, synth])?;
    place("", 0);
    let saved = home.path("Style.operf");
    let mut s = session(BLOCK)?;
    let (style, tracks) = band(&mut s, &arranger, &synth, 3)?;
    let free = phrase(&mut s, 120)?;
    let mut s = session(BLOCK)?;
    band(&mut s, &arranger, &synth, 3)?;
    for (t, &part) in tracks.iter().enumerate() {
        s.set_part_input(part, PartInput { max_notes: 1, ..from(style, 1 << t, 0xffff) })?; // the phrase holds two
    }
    s.commit()?;
    s.save_performance(&saved)?;
    let expected = phrase(&mut s, 120)?;
    assert!(peak(&expected) > 0.0 && expected != free, "each plays one note at a time");

    let mut opened = session(BLOCK)?;
    opened.load_performance(&saved, false)?;
    let inputs = |s: &Session| s.parts().iter().map(|p| p.input.clone()).collect::<Vec<_>>();
    assert_eq!(inputs(&opened), inputs(&s), "the inputs are read as they were");
    assert!(phrase(&mut opened, 120)? == expected, "it sounds the same opened again, its limits with it");

    // One track chosen brings the arranger it plays from, under new numbers.
    let mut into = session(BLOCK)?;
    placed(&mut into, "Lead", &synth, PartInput { kind: InputKind::None, ..PartInput::default() })?;
    into.commit()?;
    into.import_performance(&saved, &[tracks[1]], &[])?;
    let (from_id, track) = (into.parts().iter().find(|p| p.name == "Style").ok_or("no arranger came")?.id, into.parts().iter().find(|p| p.name == "Track 2").ok_or("no track")?);
    assert_eq!((track.input.part, track.input.zones[0].ports, into.parts().len()), (from_id, 0b10, 3));
    assert_ne!(from_id, style, "renumbered beside the part that was there");
    assert!(peak(&phrase(&mut into, 120)?) > 0.0, "the imported track plays");

    for (part, input, why) in [(style, from(tracks[0], 0, 0xffff), "loop"), (style, from(style, 0, 0xffff), "loop"), (style, from(99, 0, 0xffff), "part"), (tracks[0], PartInput { kind: InputKind::None, ..from(style, 0, 0xffff) }, "notes")] {
        let refused = s.set_part_input(part, input).err().unwrap_or_default();
        assert!(refused.contains(why), "{why}: {refused}");
    }
    let document = std::path::Path::new(&saved).join("performance.json");
    let text = std::fs::read_to_string(&document).map_err(|e| e.to_string())?;
    let named = format!(r#""receive":{{}},"part":{style}}}"#);
    assert!(text.contains(&named), "the input names its part: {text}");
    for (to, why) in [(tracks[0], "loop"), (99, "unknown part")] {
        std::fs::write(&document, text.replacen(&named, &format!(r#""receive":{{}},"part":{to}}}"#), 1)).map_err(|e| e.to_string())?;
        let refused = opened.load_performance(&saved, false).err().unwrap_or_default();
        assert!(refused.contains(why), "a document whose track plays from part {to}: {refused}");
    }

    s.remove_part(style)?;
    s.commit()?;
    assert!(s.parts().iter().all(|p| p.input.kind == InputKind::None && p.input.part == 0), "the arranger gone, its tracks have no input");
    blocks(&mut s, BLOCK, 1500)?; // the last notes' tails
    assert_eq!(peak(&phrase(&mut s, 120)?), 0.0, "and the keyboard does not play them");
    s.undo()?;
    assert!(s.parts().iter().filter(|p| p.input.part == style).count() == 3, "undo puts them back on it");
    blocks(&mut s, BLOCK, 2)?;
    assert!(peak(&phrase(&mut s, 120)?) > 0.0);
    Ok(())
}

/// A plugin whose notes go on past a second note effect: the last that sends any plays the parts, and past it switched off, the
/// one before.
#[test]
fn the_last_plugin_that_sends_notes_plays_the_parts() -> Res {
    let Some([arranger, synth, transpose]) = fixtures(["OSCAIRN_TEST_ARRANGER", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let _home = Home::new("arranger-chain")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let (style, tracks) = band(&mut s, &arranger, &synth, 1)?;
    let after = s.add("After", &transpose, "")?;
    s.insert_into_part(style, 1, after, ChainPlace::default())?;
    s.commit()?;
    // The plugins whose notes reach the track.
    let players = |s: &Session| s.wires().iter().filter(|w| w.part == tracks[0] && w.kind == WireKind::Notes && w.connected).map(|w| w.from).collect::<Vec<_>>();
    let first = node(&s, "Style")?;
    assert_eq!(players(&s), [after], "the last one plays it");
    s.set_node_enabled(after, false)?;
    s.commit()?;
    assert!(players(&s).contains(&first), "past it switched off, the arranger does: {:?}", players(&s));
    s.set_node_enabled(after, true)?;
    s.commit()?;
    assert_eq!(players(&s), [after]);
    Ok(())
}

/// A part on an arranger is not the keyboard's: its MIDI out sends the arranger's notes, the chord held on the keyboard is not at
/// its input, and a wheel its Sound gives another use does not close it to the arranger's own.
#[test]
fn a_part_on_an_arranger_is_not_the_keyboards() -> Res {
    let Some([arranger, synth, follower]) = fixtures(["OSCAIRN_TEST_ARRANGER", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FOLLOWER"]) else { return Ok(()) };
    let _home = Home::new("arranger-keyboard")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let style = placed(&mut s, "Style", &arranger, PartInput::default())?;
    let out = s.add_part("Out", from(style, 1 << 5, 0xffff), None)?;
    let mut module = DeviceRule::default();
    (module.kind, module.pattern) = (DEVICE_RULE_KINDS.iter().position(|k| *k == "usbNamed").unwrap(), "Module".into());
    s.set_midi_outputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 3, name: "Module".into(), port: 0 }]);
    s.set_part_midi_out(out, PartMidiOut { devices: vec![module], channel: 0 })?;
    s.commit()?;
    blocks(&mut s, BLOCK, 2)?;
    s.note(true, 60, 0.8, 0)?;
    block(&mut s, BLOCK)?;
    let sent: Vec<_> = s.audio.midi_output().iter().map(|m| (m.bytes[0], m.bytes[1])).collect();
    assert_eq!(sent, [(0x95, 65)], "port 6's note alone, on its channel");

    for (input, chord) in [(PartInput::default(), true), (from(style, 1, 0xffff), false)] {
        let mut s = session(BLOCK)?;
        assert_eq!(placed(&mut s, "Style", &arranger, PartInput::default())?, style);
        placed(&mut s, "Follower", &follower, input)?;
        s.commit()?;
        for key in [48, 52, 55] {
            s.note(true, key, 0.8, 0)?;
        }
        blocks(&mut s, BLOCK, 4)?;
        assert_eq!(block(&mut s, BLOCK)?.0[BLOCK - 1] != 0.0, chord, "the keyboard's chord at the part's input"); // the fixture's first output: the chord, 0 for none
    }

    let mut s = session(BLOCK)?;
    let wheels = ControlGroup { kind: "wheels".into(), count: 2, functions: vec!["pitchBend".into(), "modulation".into()], ..ControlGroup::default() };
    s.set_controllers(vec![wheels], Vec::new())?;
    let (_, tracks) = band(&mut s, &arranger, &synth, 1)?;
    let keys = placed(&mut s, "Keys", &synth, PartInput::default())?;
    for (part, name) in [(tracks[0], "Track 1"), (keys, "Keys")] {
        let target = Assignment { kind: AssignmentKind::Parameter, node: node(&s, name)?, param: s.parameters(node(&s, name)?)?[0].id, id: 0 };
        s.assign("wheel:2", target, part, false)?;
    }
    s.commit()?;
    let closed = |s: &Session, part: u32| s.wires().iter().any(|w| w.part == part && w.kind == WireKind::Notes && w.zones.iter().any(|z| z.functions != 0));
    assert_eq!((closed(&s, tracks[0]), closed(&s, keys)), (false, true));
    Ok(())
}

/// Sounds into the right-hand parts while the style plays, and into the style's parts while the right hand holds a note: what the
/// other parts play is the same, sample for sample, as with no load at all.
#[test]
fn sounds_come_into_some_parts_while_the_others_play_on() -> Res {
    let Some([arranger, synth, delay]) = fixtures(["OSCAIRN_TEST_ARRANGER", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("arranger-sounds")?;
    let [arranger, synth, delay] = bundle(&home, [arranger, synth, delay])?;
    for (label, worker, hosts) in placements() {
        place(&worker, hosts);
        // The Sounds: a synth, and a synth through a delay.
        let mut library = session(BLOCK)?;
        let plain = placed(&mut library, "Plain", &synth, PartInput::default())?;
        let wet = placed(&mut library, "Wet", &synth, PartInput::default())?;
        let echo = library.add("Echo", &delay, "")?;
        library.insert_into_part(wet, 1, echo, ChainPlace::default())?;
        library.commit()?;
        let (plain, wet) = (library.save_part_as_sound(plain, "Plain", true)?.id, library.save_part_as_sound(wet, "Wet", true)?.id);
        drop(library);

        for right in [true, false] {
            let render = |load: bool| -> Res<(Vec<f32>, Rig, [u32; 2])> {
                let mut s = session(BLOCK)?;
                let (_, tracks) = band(&mut s, &arranger, &synth, 4)?;
                let hands = [placed(&mut s, "Right 1", &synth, PartInput::default())?, placed(&mut s, "Right 2", &synth, PartInput::default())?];
                let swapped = if right { hands } else { [tracks[0], tracks[1]] };
                for part in swapped {
                    s.set_part_level(part, 0.0, false)?; // only the parts left alone are heard
                }
                s.commit()?;
                let mut sound = Vec::new();
                s.note(true, 48, 0.8, 0)?;
                for at in 0..300 {
                    if load && at == 100 {
                        s.load_sounds(&[(swapped[0], &wet), (swapped[1], &plain)])?;
                    }
                    if at == 150 {
                        s.note(true, 52, 0.8, 0)?;
                    }
                    sound.extend(block(&mut s, BLOCK)?.0);
                }
                Ok((sound, s, swapped))
            };
            let (still, ..) = render(false)?;
            let (loaded, mut s, swapped) = render(true)?;
            assert!(peak(&still[still.len() / 2..]) > 0.0, "{label}: the others sound");
            assert!(loaded == still, "{label}, right {right}: the parts left alone play as if nothing was loaded");
            for (part, name) in swapped.into_iter().zip(["Wet", "Plain"]) {
                assert!(s.parts().iter().any(|p| p.id == part && p.name == name && !p.from.modified), "{label}: {name} is in part {part}, not edited since");
            }
            // The new ones are heard, by what plays them.
            for p in s.parts().iter().map(|p| p.id).collect::<Vec<_>>() {
                s.set_part_level(p, if swapped.contains(&p) { 1.0 } else { 0.0 }, false)?;
            }
            s.commit()?;
            blocks(&mut s, BLOCK, 1500)?;
            s.note(true, 60, 0.8, 0)?;
            blocks(&mut s, BLOCK, 4)?;
            assert!(peak(&block(&mut s, BLOCK)?.0) > 0.0, "{label}, right {right}: the new Sounds play");
        }
    }
    place("", 0);
    Ok(())
}

/// A set of Sounds is one undo step, and one that cannot be loaded, found out before or after another was put in its part,
/// leaves every part as it was.
#[test]
fn a_set_of_sounds_is_loaded_whole_or_not_at_all() -> Res {
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("arranger-whole")?;
    let [synth, delay] = bundle(&home, [synth, delay])?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let one = placed(&mut s, "One", &synth, PartInput::default())?;
    let two = placed(&mut s, "Two", &synth, PartInput::default())?;
    let echo = s.add("Echo", &delay, "")?;
    s.insert_into_part(two, 1, echo, ChainPlace::default())?;
    s.commit()?;
    let (plain, wet) = (s.save_part_as_sound(one, "Plain", true)?.id, s.save_part_as_sound(two, "Wet", true)?.id);

    let mut s = session(BLOCK)?;
    let one = placed(&mut s, "One", &synth, PartInput::default())?;
    let two = placed(&mut s, "Two", &synth, PartInput::default())?;
    s.commit()?;
    let as_it_was = |s: &Session| (s.parts().to_vec(), s.wires().to_vec(), s.history(), s.staged());
    let before = as_it_was(&s);
    let names = |s: &mut Session, step: fn(&mut Session) -> Result<bool, String>| -> Res<Vec<String>> {
        step(s)?;
        Ok(s.parts().iter().map(|p| p.name.clone()).collect())
    };
    s.load_sounds(&[(one, &plain), (two, &wet)])?;
    assert_eq!(names(&mut s, |_| Ok(true))?, ["Plain", "Wet"]);
    assert_eq!(names(&mut s, Session::undo)?, ["One", "Two"], "one step back");
    assert_eq!(names(&mut s, Session::redo)?, ["Plain", "Wet"], "and one forward");
    s.undo()?;
    assert_eq!(s.parts(), before.0);

    // Three synths fit the memory, and a delay beside them does not: the first Sound is in its part when the second is refused.
    s.set_budget(Budget { memory: u64::MAX / 2, ..Budget::default() })?;
    let used = s.estimate("")?.memory;
    let per = used / 2;
    assert!(per > 0, "the plugins count: {used}");
    s.set_budget(Budget { cpu: 0.9, memory: used + per + 1024, ..Budget::default() })?;
    let before = as_it_was(&s);
    let why = s.load_sounds(&[(one, &plain), (two, &wet)]).err().unwrap_or_default();
    assert!(why.contains("memory"), "{why}");
    let after = as_it_was(&s);
    assert_eq!((&after.0, &after.2, after.3), (&before.0, &before.2, before.3), "every part as it was, with no step");
    let ends = |wires: &[oscairn_control::session::Wire]| {
        let mut ends: Vec<_> = wires.iter().map(|w| (w.part, w.from, w.to)).collect();
        ends.sort_unstable();
        ends
    };
    assert_eq!(ends(&after.1), ends(&before.1));
    s.load_sounds(&[(one, &plain)])?;
    s.undo()?;
    s.set_budget(Budget::default())?;

    let before = as_it_was(&s);
    for (sounds, why) in [
        (vec![(one, plain.as_str()), (two, "nothing")], "no such Sound"),
        (vec![(one, plain.as_str()), (one, wet.as_str())], "one Sound at a time"),
        (vec![(one, plain.as_str()), (99, wet.as_str())], "part"),
    ] {
        let refused = s.load_sounds(&sounds).err().unwrap_or_default();
        assert!(refused.contains(why), "{why}: {refused}");
        let after = as_it_was(&s);
        assert!(after.0 == before.0 && after.1 == before.1 && after.3 == before.3, "{why}: nothing changed");
    }
    s.note(true, 60, 0.8, 0)?;
    blocks(&mut s, BLOCK, 4)?;
    assert!(peak(&block(&mut s, BLOCK)?.0) > 0.0, "the parts still play");
    Ok(())
}

/// What a client that follows `params.changed` hears of a node's parameters, by its own count of time.
struct Follower {
    rpc: JsonRpc,
    now: u64,
}
impl Follower {
    /// The next values the plugin itself told of parameters 1 to 3, blocks played until one comes.
    fn next(&mut self, s: &mut Rig, node: u32) -> Res<Vec<(u32, f64)>> {
        let mut told = Vec::new();
        until(s, BLOCK, std::time::Duration::from_secs(10), |s| {
            self.now += 20_000_000;
            for line in self.rpc.notifications(s, self.now) {
                let Some(Value::Array(changes)) = json::parse(line.as_bytes()).and_then(|v| v.member("params")?.member("changes").cloned()) else { continue };
                for c in &changes {
                    let (of, param) = (number(c, "node").unwrap_or(0.0), number(c, "param").unwrap_or(0.0));
                    if of == f64::from(node) && param <= 3.0 {
                        assert!(matches!(c.member("source"), Some(Value::String(s)) if s == "plugin"), "the plugin's own: {line}");
                        told.push((param as u32, number(c, "value").unwrap_or(f64::NAN)));
                    }
                }
            }
            !told.is_empty()
        })?;
        Ok(told)
    }
}

/// The chord, the section and the one waiting reach a client as they change, with their names, in every placement; they are the
/// plugin's to set, and telling them is no edit.
#[test]
fn a_client_hears_what_the_arranger_plays_now() -> Res {
    let Some([arranger, synth]) = fixtures(PLUGINS) else { return Ok(()) };
    let home = Home::new("arranger-status")?;
    for (label, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut s = session(BLOCK)?;
        band(&mut s, &arranger, &synth, 1)?;
        s.save_performance(&home.path(label))?;
        let node = node(&s, "Style")?;
        blocks(&mut s, BLOCK, 4)?;
        let mut f = Follower { rpc: JsonRpc::new(), now: 1_000_000_000 };
        call(&mut f.rpc, &mut s, "subscribe", r#"{"topics":["params.changed"]}"#)?;
        let text = |f: &mut Follower, s: &mut Rig, param: u32, value: f64| -> Res<String> {
            match call(&mut f.rpc, s, "params.text", &format!(r#"{{"node":{node},"param":{param},"value":{value}}}"#))?.member("text") {
                Some(Value::String(t)) => Ok(t.clone()),
                other => Err(format!("{other:?}")),
            }
        };
        s.note(true, 57, 0.8, 0)?;
        s.note(true, 60, 0.8, 0)?;
        let mut chord = f.next(&mut s, node)?;
        while chord.last() != Some(&(3, 22.0)) {
            let more = f.next(&mut s, node)?;
            assert!(!more.is_empty(), "{label}: the chord comes: {chord:?}");
            chord.extend(more);
        }
        assert_eq!(text(&mut f, &mut s, 3, 22.0)?, "Am", "{label}");
        assert!(!s.unsaved(), "{label}: telling it is no edit");

        s.set_parameter(node, 10, 2.0)?;
        let mut told = f.next(&mut s, node)?;
        while told.last().is_some_and(|t| *t != (2, -1.0)) && told.len() < 8 {
            let more = f.next(&mut s, node)?;
            if more.is_empty() {
                break;
            }
            told.extend(more);
        }
        // The one waiting, then at the bar the section and none waiting; a slow client may miss the first, never the last.
        assert!(told.ends_with(&[(1, 2.0), (2, -1.0)]) || told.ends_with(&[(2, -1.0)]) && told.contains(&(1, 2.0)), "{label}: {told:?}");
        assert_eq!((text(&mut f, &mut s, 1, 2.0)?, text(&mut f, &mut s, 2, -1.0)?), ("Fill".into(), "None".into()), "{label}");
        assert!(s.set_parameter(node, 1, 0.0).is_err(), "{label}: a client does not set it");
        let list = call(&mut f.rpc, &mut s, "params.list", &format!(r#"{{"node":{node}}}"#))?;
        let Some(Value::Array(list)) = list.member("parameters") else { return Err("no parameters".into()) };
        let read_only: Vec<bool> = list.iter().map(|p| number(p, "flags").is_ok_and(|f| f as u32 & 8 != 0)).collect();
        assert_eq!(read_only, [true, true, true, false], "{label}: params.list says which");
    }
    place("", 0);
    Ok(())
}

/// docs/developing/arrangers.md is what the host does: its requests run in order on the parts it describes, its notification has
/// the form a client gets, and its limits are the host's.
#[test]
fn the_guide_for_arrangers_is_what_the_host_does() -> Res {
    let Some([arranger, synth]) = fixtures(PLUGINS) else { return Ok(()) };
    let home = Home::new("arranger-guide")?;
    let [arranger, synth] = bundle(&home, [arranger, synth])?;
    place("", 0);
    let guide = include_str!("../../../../docs/developing/arrangers.md");
    let examples: Vec<&str> = guide.split("```json\n").skip(1).filter_map(|e| e.split("\n```").next()).collect();
    assert_eq!(examples.len(), 8, "the guide's examples");

    let mut s = session(BLOCK)?;
    let lead = placed(&mut s, "Lead", &synth, PartInput::default())?;
    s.commit()?;
    let (lead, pad) = (s.save_part_as_sound(lead, "Lead", true)?.id, s.save_part_as_sound(lead, "Pad", true)?.id);
    let mut s = session(BLOCK)?;
    assert_eq!(placed(&mut s, "Style", &arranger, PartInput::default())?, 1, "the arranger's part");
    assert_eq!(node(&s, "Style")?, 1, "and node");
    for part in 2..=5 {
        assert_eq!(placed(&mut s, &format!("Part {part}"), &synth, PartInput::default())?, part);
    }
    s.commit()?;

    let mut rpc = JsonRpc::new();
    let (mut method_replies, mut shown) = (Vec::new(), None);
    for example in examples {
        let request = example.replace("lead-sound", &lead).replace("pad-sound", &pad);
        let parsed = json::parse(request.as_bytes()).ok_or_else(|| format!("not JSON: {request}"))?;
        let Some(Value::String(method)) = parsed.member("method").cloned() else { return Err(format!("no method: {request}")) };
        if parsed.member("id").is_none() {
            shown = Some(parsed);
            continue;
        }
        let reply = rpc.dispatch(&mut s, request.as_bytes()).unwrap_or_default();
        method_replies.push((method.clone(), result(&method, &reply)?));
    }
    let input = |s: &Session, id: u32| s.parts().iter().find(|p| p.id == id).map(|p| (p.input.part, p.input.zones[0].ports, p.input.zones[0].channels));
    assert_eq!((input(&s, 2), input(&s, 3)), (Some((1, 1, 0xffff)), Some((1, 2, 2))), "parts 2 and 3 take the arranger's first two ports");
    assert_eq!(s.parts().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Style", "Part 2", "Part 3", "Lead", "Pad"], "the Sounds are in parts 4 and 5");
    let words = method_replies.iter().find(|(m, _)| m == "params.text").and_then(|(_, r)| r.member("text").cloned());
    assert!(matches!(words, Some(Value::String(t)) if t == "Am"), "the value's words");

    // The notification, member by member as one that comes.
    let keys = |v: &Value| match v {
        Value::Object(m) => m.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let change = |v: &Value| match v.member("params").and_then(|p| p.member("changes")) {
        Some(Value::Array(c)) => c.iter().find(|c| number(c, "param").is_ok_and(|p| p == 3.0)).map(|c| (keys(v), keys(c), number(c, "value").ok(), c.member("source").cloned())),
        _ => None,
    };
    s.note(true, 57, 0.8, 0)?;
    s.note(true, 60, 0.8, 0)?;
    blocks(&mut s, BLOCK, 2)?;
    let sent: Vec<Value> = rpc.notifications(&mut s, 1_000_000_000).iter().filter_map(|n| json::parse(n.as_bytes())).collect();
    let sent = sent.iter().find_map(change).ok_or("the chord was not told")?;
    let shown = shown.as_ref().and_then(change).ok_or("the guide shows no change of the chord")?;
    assert_eq!(format!("{sent:?}"), format!("{shown:?}"));

    // The number of Sounds one request takes.
    assert!(guide.contains("at most 32 of them"));
    let many = |n: u32| {
        let list: Vec<String> = (1..=n).map(|p| format!(r#"{{"part":{p},"id":"none"}}"#)).collect();
        format!(r#"{{"sounds":[{}]}}"#, list.join(","))
    };
    let (fits, over) = (ask(&mut rpc, &mut s, "parts.loadSound", &many(32)), ask(&mut rpc, &mut s, "parts.loadSound", &many(33)));
    assert!(fits.contains("-32005") && fits.contains("no such Sound"), "{fits}");
    assert!(over.contains("-32602"), "{over}");
    for wrong in [r#"{"sounds":[]}"#, r#"{"part":4,"sounds":[{"part":4,"id":"x"}]}"#, r#"{"sounds":[{"part":4}]}"#, r#"{"sounds":[{"part":4,"id":"x","level":1}]}"#] {
        let refused = ask(&mut rpc, &mut s, "parts.loadSound", wrong);
        assert!(refused.contains("-32602"), "{wrong}: {refused}");
    }
    Ok(())
}
