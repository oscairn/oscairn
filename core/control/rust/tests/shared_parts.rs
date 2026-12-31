// SPDX-License-Identifier: AGPL-3.0-or-later
//! shared_parts.cpp on the Rust Session (RFC 0021, RFC 0045): Basic Synth parts sharing one instance, each its own sound,
//! channel and output bus, sound as parts on instances of their own do, each through its own part, in the engine, in
//! workers and in plugin hosts: added one by one, shared on request, undone and redone, saved, opened, switched to, and
//! after their worker restarts.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, MacroTarget, NoteZone, PartInput, Wire, GRAPH_OUTPUT};
use oscairn_engine_core::Event;
use std::collections::BTreeMap;
use std::path::Path;

/// The first three parts' sounds, by parameter; a ninth part's is the third's again.
const PATCHES: [&[(u32, f64)]; 3] = [&[(1, 0.3), (4, 1.0), (5, 11.0)], &[(1, 0.7), (4, 2.0), (5, 4.0)], &[(1, 0.5), (4, 0.0), (5, 20.0), (7, 30.0)]];
/// Each part's own meter, by name, the largest heard.
type Peaks = BTreeMap<String, f64>;

/// The environment of a test: a data folder, rendering compared rather than load (the load guard gives notes up unevenly on
/// a slow machine), and sharing asked for.
fn begin(name: &str) -> Res<Home> {
    let home = Home::new(name)?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    std::env::set_var("OSCAIRN_SHARING", "memory");
    Ok(home)
}
/// Every instance, node by node: its engine, channel and bus where shared.
fn shared(s: &Rig) -> Vec<(String, u32, u16, u32)> {
    let mut engines: BTreeMap<usize, u32> = BTreeMap::new();
    let mut out = Vec::new();
    for id in 1..200 {
        let (Some(name), Some(n)) = (s.node_name(id), s.graph().node(id)) else { continue };
        if let Some(c) = n.host.context_ref() {
            let engine = *engines.entry(std::sync::Arc::as_ptr(&c.engine) as usize).or_insert(id);
            out.push((name.to_owned(), engine, c.channel, c.bus));
        }
    }
    out
}
fn engines(s: &Rig) -> usize {
    shared(s).iter().map(|x| x.1).collect::<std::collections::BTreeSet<_>>().len()
}
/// Plugin instances playing.
fn instances(s: &mut Rig) -> usize {
    s.engine_timing(false).instances.iter().filter(|i| i.in_use).count()
}
fn render(s: &mut Rig, into: &mut Vec<f32>, events: &[Event]) -> Res {
    s.service()?;
    let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
    s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, events, &[], &[]);
    into.extend(l.iter().chain(&r));
    Ok(())
}
fn settle(s: &mut Rig) -> Res {
    blocks(s, FRAMES, 2)
}
/// Past every tail.
fn quiet(s: &mut Rig) -> Res {
    blocks(s, FRAMES, 1200)
}
/// Until the last Performance's nodes have rung out and gone.
fn gone(s: &mut Rig) -> Res {
    for _ in 0..48000 * 31 / FRAMES {
        if s.leaving().is_empty() {
            break;
        }
        block(s, FRAMES)?;
    }
    settle(s)
}
/// A note in each of three parts' keys, held, then let go, with a bend; `then` before block `at`. What was heard and each
/// part's meter.
fn play_and(s: &mut Rig, at: usize, mut then: impl FnMut(&mut Rig) -> Res) -> Res<(Vec<f32>, Peaks)> {
    let (mut out, mut meters) = (Vec::new(), Peaks::new());
    for i in 0..300 {
        if i == at {
            then(s)?;
        }
        let events: Vec<Event> = match i {
            1 | 120 => [20, 60, 100].map(|k| Event::note(i == 1, k, if i == 1 { 0.8 } else { 0.0 }, 0, 0, 0)).to_vec(),
            30 => vec![Event::midi(0xe0, 0, 90, 0)],
            200 => vec![Event::midi(0xe0, 0, 64, 0)],
            _ => Vec::new(),
        };
        render(s, &mut out, &events)?;
        for m in s.part_meters() {
            if let Some(p) = s.parts().iter().find(|p| p.id == m.part) {
                let most = meters.entry(p.name.clone()).or_default();
                *most = most.max(m.peak);
            }
        }
    }
    Ok((out, meters))
}
fn play(s: &mut Rig) -> Res<Vec<f32>> {
    Ok(play_and(s, usize::MAX, |_| Ok(()))?.0)
}
fn heard(s: &mut Rig) -> Res<Peaks> {
    Ok(play_and(s, usize::MAX, |_| Ok(()))?.1)
}
fn difference(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return f32::MAX;
    }
    a.iter().zip(b).fold(0.0, |most, (x, y)| most.max((x - y).abs()))
}
fn alike(a: &[f32], b: &[f32], what: &str) {
    let off = difference(a, b);
    assert!(peak(a) > 1e-3 && off < 1e-6, "{what}: off by {off}, of {}", peak(a));
}
/// Each part's own meter as expected, each sounding: a shared sound on another part's bus shows on that part, not its own.
fn metered(expected: &Peaks, got: &Peaks, what: &str) {
    assert!(expected.keys().eq(got.keys()) && expected.iter().all(|(name, &p)| p > 1e-3 && got.get(name).is_some_and(|g| (g - p).abs() < 1e-6)), "{what}: each part's own meter: {got:?}, not {expected:?}");
}
fn keys_of(i: u32, n: u32) -> PartInput {
    let wide = if n == 3 { 43 } else { 128 / n };
    let high = if i + 1 == n { 127 } else { (wide * i + wide - 1).min(127) };
    PartInput { zones: vec![NoteZone { low_key: (wide * i) as u8, high_key: high as u8, ..NoteZone::default() }], ..PartInput::default() }
}
fn part_with(s: &mut Rig, name: &str, input: PartInput, node: u32) -> Res<u32> {
    let part = s.add_part(name, input, None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    Ok(part)
}
/// `n` parts on an instance each, as a Performance from before parts shared, or a converted one.
fn separately(s: &mut Rig, synth: &str, n: u32) -> Res {
    std::env::set_var("OSCAIRN_SHARING", "cpu");
    for i in 0..n {
        let node = s.add(&format!("synth {i}"), synth, "")?;
        part_with(s, &format!("Part {i}"), keys_of(i, n), node)?;
        for &(param, value) in PATCHES.iter().cycle().nth(i as usize).copied().unwrap_or_default() {
            assert!(s.set_parameter(node, param, value)?, "a value of part {i}");
        }
    }
    std::env::set_var("OSCAIRN_SHARING", "memory");
    settle(s)?;
    assert!(shared(s).is_empty(), "an instance each");
    Ok(())
}
/// Three parts as `separately`, the second and third added (on their own, sharing the first's instance) or asked to share.
fn build(s: &mut Rig, synth: &str, asked: bool) -> Res<Vec<u32>> {
    let mut nodes: Vec<u32> = Vec::new();
    for (i, patch) in (0..).zip(PATCHES) {
        let name = format!("synth {i}");
        let node = match nodes.first() {
            Some(&first) if asked => share(s, &name, first)?,
            _ => s.add(&name, synth, "")?,
        };
        part_with(s, &format!("Part {i}"), keys_of(i, 3), node)?;
        let sound = s.prepare_sound(node, &format!("Sound {i}"), patch, "", "", "", "", "").map_err(|e| e.message)?;
        assert!(s.select_sound(node, sound, -1).map_err(|e| e.message)?, "a sound for part {i}");
        nodes.push(node);
    }
    settle(s)?;
    Ok(nodes)
}
fn part_id(s: &Rig, at: usize) -> Res<u32> {
    s.parts().get(at).map(|p| p.id).ok_or_else(|| format!("no part {at}"))
}
fn synth_of(s: &Rig, at: usize) -> Res<u32> {
    s.parts().get(at).and_then(|p| p.chain.first().copied()).ok_or_else(|| format!("no synth in part {at}"))
}
/// Levels on two parts and an insert halving the third's sound, so a sound on a wrong bus is heard.
fn dress(s: &mut Rig, fixture: &str) -> Res {
    let (a, b, c) = (part_id(s, 0)?, part_id(s, 1)?, part_id(s, 2)?);
    s.set_part_level(a, 0.5, false)?;
    s.set_part_level(b, 0.25, false)?;
    let insert = s.add("insert", fixture, "org.kick.test.effect")?;
    s.insert_into_part(c, 1, insert, ChainPlace::default())?;
    s.commit()?;
    settle(s)
}
fn undo_until(s: &mut Rig, done: impl Fn(&Rig) -> bool) -> Res {
    while !done(s) && s.undo()? {}
    settle(s)
}
fn remove_first(s: &mut Rig, parts: usize) -> Res {
    for _ in 0..parts {
        let (part, node) = (part_id(s, 0)?, synth_of(s, 0)?);
        s.remove_part(part)?;
        s.remove(node, false)?;
    }
    s.commit()?;
    settle(s)
}
fn open(path: &str) -> Res<Rig> {
    let mut s = session(FRAMES)?;
    s.load_performance(path, false)?;
    block(&mut s, FRAMES)?;
    Ok(s)
}
fn document(folder: &str) -> Res<String> {
    std::fs::read_to_string(Path::new(folder).join("performance.json")).map_err(|e| e.to_string())
}
/// The workers killed, reported and restarted.
fn restart(s: &mut Rig) -> Res {
    use std::time::Duration;
    kill_workers()?;
    assert!(until(s, FRAMES, Duration::from_secs(5), |s| !failures(s).is_empty())?, "the crash is reported");
    assert!(until(s, FRAMES, Duration::from_secs(10), |s| failures(s).is_empty())?, "and the restart over: {}", failures(s));
    quiet(s)
}
/// Three parts on one instance, edited since they were made (a level, a control's value on one joiner and its modulation of
/// the other, the mod wheel up), sound as before once its worker restarts: each sound selected on its channel, on its bus,
/// with its values.
fn restored(s: &mut Rig, what: &str) -> Res {
    assert!(engines(s) == 1 && shared(s).len() == 3, "{what}: one instance");
    let (one, two) = (synth_of(s, 1)?, synth_of(s, 2)?);
    s.set_parameter(one, 2, 0.6)?;
    let knob = s.add_macro("Knob", 0)?;
    let on = |node, start, end, relative| MacroTarget { node, param: 1, start, end, relative, ..MacroTarget::default() };
    s.set_macro_targets(knob, &[on(one, 0.2, 0.8, false), on(two, 0.1, 0.9, true)])?;
    s.set_macro(knob, 0.2)?;
    s.commit()?;
    render(s, &mut Vec::new(), &[Event::midi(0xb0, 1, 100, 0)])?;
    quiet(s)?;
    let before = heard(s)?;
    quiet(s)?;
    restart(s)?;
    metered(&before, &heard(s)?, &format!("{what}, after its worker restarts"));
    Ok(())
}

#[test]
fn parts_added_share_an_instance_and_sound_apart() -> Res {
    let Some([synth, fixture]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = begin("shared-added")?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        let mut s = session(FRAMES)?;
        separately(&mut s, &synth, 3)?;
        let reference = play(&mut s)?;
        quiet(&mut s)?;
        dress(&mut s, &fixture)?;
        let dressed = heard(&mut s)?;

        for asked in [false, true] {
            let mut s = session(FRAMES)?;
            build(&mut s, &synth, asked)?;
            let layout: Vec<_> = shared(&s).into_iter().map(|(_, engine, channel, bus)| (engine, channel, bus)).collect();
            assert!(matches!(layout.as_slice(), [(a, 0, 0), (b, 1, 1), (c, 2, 2)] if a == b && b == c), "one engine, a channel each, the first on the main output and a bus each for the others: {layout:?}");
            assert_eq!(instances(&mut s), 1);
            alike(&reference, &play(&mut s)?, "they sound as three instances");
            quiet(&mut s)?;
            dress(&mut s, &fixture)?;
            metered(&dressed, &heard(&mut s)?, "each through its own part");
        }

        // The third add undone and redone.
        let mut s = session(FRAMES)?;
        let nodes = build(&mut s, &synth, false)?;
        let third = *nodes.last().ok_or("no node")?;
        undo_until(&mut s, |s| !s.graph().contains(third))?;
        assert_eq!(shared(&s).len(), 2, "the third add undone");
        while s.redo()? {}
        settle(&mut s)?;
        assert!(s.graph().contains(third) && shared(&s).len() == 3, "and redone");
        alike(&reference, &play(&mut s)?, "redone, as before");
    }
    Ok(())
}

/// The add that made the first node its engine's, undone: an instance of its own again, whose main output alone is active.
#[test]
fn a_join_undone_leaves_an_instance_of_its_own() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = begin("shared-join")?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        let two = |s: &mut Rig, second: bool| -> Res<u32> {
            let (label, level) = if second { ("B", 0.25) } else { ("A", 0.5) };
            let node = s.add(label, &synth, "")?;
            let part = part_with(s, label, PartInput::default(), node)?;
            s.set_part_level(part, level, false)?;
            s.commit()?;
            settle(s)?;
            Ok(node)
        };
        std::env::set_var("OSCAIRN_SHARING", "cpu");
        let mut apart = session(FRAMES)?;
        two(&mut apart, false)?;
        two(&mut apart, true)?;
        let both = heard(&mut apart)?;
        std::env::set_var("OSCAIRN_SHARING", "memory");
        let mut s = session(FRAMES)?;
        two(&mut s, false)?;
        assert!(shared(&s).is_empty(), "one alone keeps an instance of its own");
        let (solo, alone) = play_and(&mut s, usize::MAX, |_| Ok(()))?;
        quiet(&mut s)?;
        let joined = two(&mut s, true)?;
        assert_eq!(shared(&s).len(), 2, "the second makes the first its engine's first node");
        metered(&both, &heard(&mut s)?, "joined");
        quiet(&mut s)?;
        undo_until(&mut s, |s| !s.graph().contains(joined) && s.parts().len() == 1)?;
        assert!(shared(&s).is_empty(), "undone, the first has its own instance again");
        let (again, meters) = play_and(&mut s, usize::MAX, |_| Ok(()))?;
        alike(&solo, &again, "and sounds as before");
        metered(&alone, &meters, "in its own part");
    }
    Ok(())
}

/// An instance holds eight sounds: the ninth has one of its own, which the tenth joins.
#[test]
fn a_full_instance_spills() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = begin("shared-spill")?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        for asked in [false, true] {
            let mut s = session(FRAMES)?;
            let first = s.add("synth 0", &synth, "")?;
            for i in 1..10 {
                let name = format!("synth {i}");
                if asked { share(&mut s, &name, first)? } else { s.add(&name, &synth, "")? };
                if i == 8 && !asked {
                    assert!(shared(&s).len() == 8 && !shared(&s).iter().any(|x| x.0 == "synth 8"), "the ninth on its own");
                }
            }
            s.commit()?;
            block(&mut s, FRAMES)?;
            let layout = shared(&s);
            let on = |engine: u32| layout.iter().filter(|x| x.1 == engine).map(|x| x.0.as_str()).collect::<Vec<_>>();
            assert_eq!((layout.len(), engines(&s), instances(&mut s)), (10, 2, 2));
            assert_eq!((on(first).len(), on(node(&s, "synth 8")?)), (8, vec!["synth 8", "synth 9"]), "asked {asked}: {layout:?}");
        }
    }
    Ok(())
}

/// A node with a wire leaving another output than main (a ports split's lane, a wire drawn in Routing) is never grouped, so
/// a port is never a sound's bus and a lane at once; the others share as before.
#[test]
fn a_node_wired_from_another_output_is_not_shared() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = begin("shared-lanes")?;
    let Some(mut s) = lanes(&synth)? else { return Ok(()) };
    lone(&mut s)
}
fn lanes(synth: &str) -> Res<Option<Rig>> {
    place("", 0);
    let mut s = session(FRAMES)?;
    let alone = s.add("lanes", synth, "")?;
    let Some(aux) = s.graph().node(alone).and_then(|n| n.host.ports(false, |ps| ps.iter().find(|p| p.flags & 1 == 0).map(|p| p.id))) else {
        return Ok(None); // draft-5 plugin with Main only has no non-main CLAP output port
    };
    part_with(&mut s, "Lanes", PartInput::default(), alone)?;
    let to_port = s.parts().first().ok_or("no part")?.output;
    s.connect_ports(Wire { from: alone, from_port: aux, to: GRAPH_OUTPUT, to_port, ..Wire::default() })?;
    s.commit()?;
    for name in ["other", "third"] {
        s.add(name, synth, "")?;
        s.commit()?;
    }
    block(&mut s, FRAMES)?;
    Ok(Some(s))
}
fn lone(s: &mut Rig) -> Res {
    let layout = shared(s);
    assert!(layout.len() == 2 && engines(s) == 1 && !layout.iter().any(|x| x.0 == "lanes"), "the others share without it: {layout:?}");
    let alone = node(s, "lanes")?;
    assert!(s.wires().iter().any(|w| w.from == alone && w.from_port != 0), "its wire kept");
    Ok(())
}

#[test]
fn an_instance_added_to_is_restored_when_its_worker_restarts() -> Res {
    let Some([synth, fixture, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = begin("shared-restart")?;
    place(&worker, 0);
    let mut s = session(FRAMES)?;
    build(&mut s, &synth, false)?;
    dress(&mut s, &fixture)?;
    restored(&mut s, "added")
}

/// Its worker crashed past its restarts: the Session goes on servicing, its parts silent.
#[test]
fn a_shared_instance_given_up_does_not_stop_the_session() -> Res {
    use std::time::Duration;
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = begin("shared-given-up")?;
    place(&worker, 0);
    let mut s = session(FRAMES)?;
    let first = s.add("one", &synth, "")?;
    share(&mut s, "two", first)?;
    s.commit()?;
    let over = |s: &Rig| failures(s).contains("not restarted");
    for _ in 0..8 {
        if over(&s) || workers().is_empty() {
            break;
        }
        kill_workers()?;
        until(&mut s, FRAMES, Duration::from_secs(5), |s| !failures(s).is_empty())?;
        until(&mut s, FRAMES, Duration::from_secs(5), |s| over(s) || failures(s).is_empty())?;
    }
    assert!(over(&s), "the worker given up: {}", failures(&s));
    blocks(&mut s, FRAMES, 3).map_err(|e| format!("the Session's service goes on: {e}"))
}

#[test]
fn a_performance_opens_on_one_instance_and_sounds_the_same() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = begin("shared-open")?;
    let [synth] = bundle(&home, [synth])?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        let [separate, nine] = ["separate", "nine"].map(|f| home.path(&format!("{f}-{name}")));
        let mut s = session(FRAMES)?;
        separately(&mut s, &synth, 3)?;
        s.save_performance(&separate)?;
        let reference = play(&mut s)?;
        assert_eq!(document(&separate)?.matches(r#""sound":null"#).count(), 3, "saved with an instance each");
        let mut s = open(&separate)?;
        assert_eq!((instances(&mut s), shared(&s).len(), engines(&s)), (1, 3, 1), "saved apart, opened on one instance");
        assert_eq!(values(&s, 1)?, (0.7, 4.0), "a sharing part shows its own sound's values");
        alike(&reference, &play(&mut s)?, "one instance sounds as three");
        quiet(&mut s)?;

        // The second part removed, and undone.
        let (part, node) = (part_id(&s, 1)?, synth_of(&s, 1)?);
        s.remove_part(part)?;
        s.remove(node, false)?;
        s.commit()?;
        block(&mut s, FRAMES)?;
        assert_eq!(shared(&s).len(), 2, "the second part and its node removed");
        assert!(difference(&reference, &play(&mut s)?) > 1e-3, "without it the output differs");
        quiet(&mut s)?;
        undo_until(&mut s, |s| s.graph().contains(node) && s.parts().len() == 3)?;
        assert_eq!(shared(&s).len(), 3, "undone, it is back on the instance");
        alike(&reference, &play(&mut s)?, "undone");
        quiet(&mut s)?;

        // Opened again, into the playing instance.
        s.load_performance(&separate, false)?;
        gone(&mut s)?;
        assert_eq!((instances(&mut s), shared(&s).len(), engines(&s)), (1, 3, 1), "into the playing instance");
        alike(&reference, &play(&mut s)?, "as it does opened fresh");

        // Nine parts, past an instance's eight sounds.
        let mut s = session(FRAMES)?;
        separately(&mut s, &synth, 9)?;
        s.save_performance(&nine)?;
        let all = play(&mut s)?;
        let mut s = open(&nine)?;
        assert_eq!((instances(&mut s), shared(&s).len(), engines(&s)), (2, 9, 2), "nine parts open on two instances");
        alike(&all, &play(&mut s)?, "and sound as nine");
    }
    // A node kept off the instance as it is added is kept off it as its Performance opens.
    let folder = home.path("lanes");
    std::env::set_var("OSCAIRN_SHARING", "cpu");
    if let Some(mut s) = lanes(&synth)? {
        s.save_performance(&folder)?;
        std::env::set_var("OSCAIRN_SHARING", "memory");
        lone(&mut open(&folder)?)?;
    }
    Ok(())
}
/// A part's synth's cutoff-side values, by which its sound is known.
fn values(s: &Rig, part: usize) -> Res<(f64, f64)> {
    let node = synth_of(s, part)?;
    Ok((s.parameter(node, 1)?, s.parameter(node, 5)?))
}

/// Parts sharing an instance saved as such: the engine's state with its first node, each part its sound. Reopened shared,
/// apart (the default), switched to, and each part saved as a Sound of its own.
#[test]
fn a_shared_instance_is_saved_and_opens_again() -> Res {
    let Some([synth, fixture]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("shared-saved")?;
    let [synth, fixture] = bundle(&home, [synth, fixture])?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        let [separate, together, split, leftover] = ["separate", "shared", "split", "leftover"].map(|f| home.path(&format!("{f}-{name}")));
        let mut s = session(FRAMES)?;
        separately(&mut s, &synth, 3)?;
        s.save_performance(&separate)?;
        let reference = play(&mut s)?;
        let mut s = session(FRAMES)?;
        build(&mut s, &synth, false)?;
        s.save_performance(&together)?;
        let text = document(&together)?;
        assert_eq!((text.matches(r#""engine":"node-1""#).count(), text.matches(r#""sound":{"channel":"#).count()), (3, 3), "saved shared: three nodes, one engine, each its sound");
        let nodes = Path::new(&together).join("nodes");
        assert!(nodes.join("node-1/engine/snapshot").exists() && !nodes.join("node-2/engine").exists(), "the engine's state with its first node");
        let mut s = open(&together)?;
        assert_eq!((instances(&mut s), values(&s, 1)?), (1, (0.7, 4.0)), "reopened on one instance");
        alike(&reference, &play(&mut s)?, "reopened");
        quiet(&mut s)?;
        s.load_performance(&separate, false)?;
        gone(&mut s)?;
        s.load_performance(&together, false)?;
        gone(&mut s)?;
        assert_eq!((instances(&mut s), shared(&s).len()), (1, 3), "switched to, in the playing instance");
        alike(&reference, &play(&mut s)?, "switched to");
        quiet(&mut s)?;

        // A sharing part saved as a Sound of its own joins the instance where it is loaded; alone or apart it has its own.
        let second = part_id(&s, 1)?;
        let saved = s.save_part_as_sound(second, &format!("Second {name}"), true)?;
        let text = std::fs::read_to_string(home.0.join(format!("home/Sounds/Second {name}.osound/sound.json"))).map_err(|e| e.to_string())?;
        assert!(text.matches(r#""sound":null"#).count() == 1 && text.contains(r#""engine":"node-1""#), "its sound on its own");
        s.part_from_sound(&saved.id)?;
        block(&mut s, FRAMES)?;
        assert_eq!((instances(&mut s), shared(&s).len(), values(&s, 3)?), (1, 4, (0.7, 4.0)), "loaded, it joins the playing instance");
        let mut s = session(FRAMES)?;
        s.part_from_sound(&saved.id)?;
        assert!(shared(&s).is_empty(), "alone, it has an instance of its own");

        // One sound left on the instance, saved and reopened.
        let mut s = session(FRAMES)?;
        build(&mut s, &synth, false)?;
        dress(&mut s, &fixture)?;
        remove_first(&mut s, 2)?;
        let left = heard(&mut s)?;
        s.save_performance(&leftover)?;
        metered(&left, &heard(&mut open(&leftover)?)?, "one sound left, reopened");

        // Apart, the default: split as it opens, each part given its sound out of the engine's state.
        std::env::remove_var("OSCAIRN_SHARING");
        let mut s = open(&together)?;
        assert_eq!((instances(&mut s), shared(&s).len(), values(&s, 1)?), (3, 0, (0.7, 4.0)), "opened apart");
        alike(&reference, &play(&mut s)?, "split");
        quiet(&mut s)?;
        s.save_performance(&split)?;
        assert_eq!(document(&split)?.matches(r#""sound":null"#).count(), 3, "split and saved again: an instance each");
        alike(&reference, &play(&mut open(&split)?)?, "split, saved and reopened");
        let mut s = open(&separate)?;
        s.part_from_sound(&saved.id)?;
        block(&mut s, FRAMES)?;
        assert_eq!((instances(&mut s), shared(&s).len(), values(&s, 3)?), (4, 0, (0.7, 4.0)), "apart, a Sound has an instance of its own beside others");
        std::env::set_var("OSCAIRN_SHARING", "memory");
    }
    Ok(())
}

/// The engine's saved state damaged (#331): its parts open failed and silent, the part beside them plays, and a save keeps
/// the state as it was; shared and split alike.
#[test]
fn a_damaged_engine_state_fails_its_parts_alone() -> Res {
    let Some([synth, bare]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = begin("shared-damaged")?;
    for (mode, worker, hosts) in placements() {
        eprintln!("in {mode}");
        place(&worker, hosts);
        std::env::set_var("OSCAIRN_SHARING", "memory");
        let mixed = home.path(&format!("mixed-{hosts}-{}", worker.is_empty()));
        let mut s = session(FRAMES)?;
        build(&mut s, &synth, false)?;
        let node = s.add("bare", &bare, "org.kick.test.no-state")?;
        part_with(&mut s, "Bare", PartInput::default(), node)?;
        s.save_performance(&mixed)?;
        drop(s);
        let engine = Path::new(&mixed).join("nodes/node-1/engine");
        let read = |at: &Path| std::fs::read(at).map_err(|e| format!("{}: {e}", at.display()));
        let state = read(&engine.join("state/state.clap"))?;
        let half = state.get(..state.len() / 2).ok_or("an engine state")?;
        for sharing in [true, false] {
            std::env::set_var("OSCAIRN_SHARING", if sharing { "memory" } else { "cpu" });
            for (file, bytes) in [
                ("snapshot", &b""[..]),
                ("snapshot", b"sta"),
                ("state/plugin.id", b"org.other"),
                ("state/state.clap", b""),
                ("state/state.clap", half),
                ("state/state.clap", b"\xff\xfe junk"),
            ] {
                let what = format!("sharing {sharing}, {file} of {} bytes", bytes.len());
                let was = read(&engine.join(file))?;
                std::fs::write(engine.join(file), bytes).map_err(|e| e.to_string())?;
                let mut s = open(&mixed).map_err(|e| format!("{what}: opens: {e}"))?;
                let status = s.session_status();
                let failed: std::collections::BTreeSet<_> = status.failures.iter().map(|f| f.name.as_str()).collect();
                assert!(failed.into_iter().eq(["synth 0", "synth 1", "synth 2"]), "{what}: its three parts failed, no other: {}", failures(&s));
                assert_eq!(s.parts().len(), 4, "{what}: every part is there");
                assert!(status.notices.iter().any(|n| n.starts_with("synth 0 (org.oscairn.basic-synth) ") && n.contains("silent")), "{what}: the notice says so: {:?}", status.notices);
                play(&mut s)?;
                let kept = home.path("kept");
                let _ = std::fs::remove_dir_all(&kept);
                s.save_performance(&kept)?;
                for f in ["snapshot", "state/plugin.id", "state/state.clap"] {
                    assert!(read(&Path::new(&kept).join("nodes/node-1/engine").join(f))? == read(&engine.join(f))?, "{what}: a save keeps {f}");
                }
                std::fs::write(engine.join(file), was).map_err(|e| e.to_string())?;
            }
        }
    }
    std::env::set_var("OSCAIRN_SHARING", "memory");
    Ok(())
}

#[test]
fn an_opened_instance_plays_each_part_through_its_own() -> Res {
    let Some([synth, fixture]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("shared-dressed")?;
    let [synth, fixture] = bundle(&home, [synth, fixture])?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        let dressed = home.path(&format!("dressed-{name}"));
        let mut s = session(FRAMES)?;
        separately(&mut s, &synth, 3)?;
        dress(&mut s, &fixture)?;
        s.save_performance(&dressed)?;
        let expected = heard(&mut s)?;
        quiet(&mut s)?;
        remove_first(&mut s, 2)?;
        let left = heard(&mut s)?;

        let mut s = open(&dressed)?;
        assert_eq!((shared(&s).len(), engines(&s)), (3, 1), "opened on one instance");
        metered(&expected, &heard(&mut s)?, "opened sharing");
        quiet(&mut s)?;
        // Opened again as it rings out: the incoming sounds join the playing instance on buses of their own, the retiring
        // ones ring out on theirs.
        let rung = play(&mut s)?;
        quiet(&mut s)?;
        let (changed, _) = play_and(&mut s, 125, |s| s.load_performance(&dressed, false))?;
        alike(&rung, &changed, "the retiring sounds ring out on their own parts");
        assert!(!s.leaving().is_empty() && engines(&s) == 1, "the incoming parts in the playing instance beside the retiring ones");
        metered(&expected, &heard(&mut s)?, "beside the retiring ones");
        gone(&mut s)?;
        metered(&expected, &heard(&mut s)?, "the retiring ones gone");
        quiet(&mut s)?;
        remove_first(&mut s, 2)?;
        assert_eq!(shared(&s).len(), 1, "one sound left on the instance");
        metered(&left, &heard(&mut s)?, "one sound left");
    }
    Ok(())
}

/// RFC 0045: the same layout on every load, whatever played before and whatever is loaded already. Saved with the plugin's
/// path a bare file name, as a Performance converted elsewhere names it.
#[test]
fn every_load_gives_the_same_layout() -> Res {
    let Some([synth, fixture]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = begin("shared-layout")?;
    let [synth, fixture] = bundle(&home, [synth, fixture])?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        // Plugin hosts place by measured cost and what is loaded already, so there the worker is left out.
        let layout = |s: &mut Rig| -> Vec<(String, String, Vec<String>, Vec<String>)> {
            let all = s.engine_timing(false).instances;
            all.into_iter().filter(|i| i.in_use).map(|i| (i.plugin, if hosts > 0 { String::new() } else { i.worker }, i.nodes, i.parts)).collect()
        };
        let three = home.path(&format!("three-{name}"));
        let mut s = session(FRAMES)?;
        separately(&mut s, &synth, 3)?;
        s.save_performance(&three)?;
        for bias in ["memory", "cpu"] {
            let five = home.path(&format!("five-{name}-{bias}"));
            let mut s = session(FRAMES)?;
            separately(&mut s, &synth, 5)?;
            let effect = s.add("effect", &fixture, "org.kick.test.effect")?;
            part_with(&mut s, "Effect", PartInput::default(), effect)?;
            s.save_performance(&five)?;
            let file = Path::new(&synth).file_name().ok_or("no file name")?.to_string_lossy();
            let carried = document(&five)?.replace(&format!(r#""pathHint":"{}""#, in_json(&synth)), &format!(r#""pathHint":"{file}""#));
            assert!(carried.contains(&format!(r#""pathHint":"{file}""#)), "its plugin by name alone");
            std::fs::write(Path::new(&five).join("performance.json"), carried).map_err(|e| e.to_string())?;
            std::env::set_var("OSCAIRN_SHARING", bias);
            let mut s = open(&five)?;
            let fresh = layout(&mut s);
            assert_eq!((shared(&s).len(), engines(&s)), if bias == "cpu" { (0, 0) } else { (5, 1) }, "{bias}: {fresh:?}");
            s.load_performance(&three, false)?;
            gone(&mut s)?;
            quiet(&mut s)?;
            for time in 0..5 {
                s.load_performance(&five, false)?;
                gone(&mut s)?;
                assert_eq!(layout(&mut s), fresh, "{bias}: after another Performance, then reopened while it plays: load {time}");
                quiet(&mut s)?;
            }
            assert_eq!(layout(&mut open(&five)?), fresh, "{bias}: in a new Session");
            std::env::set_var("OSCAIRN_SHARING", "memory");
        }
    }
    Ok(())
}

#[test]
fn an_opened_instance_is_restored_when_its_worker_restarts() -> Res {
    let Some([synth, fixture, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = begin("shared-open-restart")?;
    let [synth, fixture] = bundle(&home, [synth, fixture])?;
    place(&worker, 0);
    let (separate, dressed) = (home.path("separate"), home.path("dressed"));
    let mut s = session(FRAMES)?;
    separately(&mut s, &synth, 3)?;
    s.save_performance(&separate)?;
    dress(&mut s, &fixture)?;
    s.save_performance(&dressed)?;
    restored(&mut open(&dressed)?, "opened")?;
    let mut s = open(&separate)?;
    play(&mut s)?;
    quiet(&mut s)?;
    s.load_performance(&dressed, false)?;
    gone(&mut s)?;
    restored(&mut s, "taken over")
}

/// Imported (importPerformance), parts saved sharing an instance share one again, each its own sound, and sound as they
/// did there; saved apart, as opened, each has its own.
#[test]
fn parts_saved_sharing_are_imported_sharing() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = begin("shared-imported")?;
    let [synth] = bundle(&home, [synth])?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        let together = home.path(&format!("shared-{name}"));
        let mut s = session(FRAMES)?;
        build(&mut s, &synth, false)?;
        s.save_performance(&together)?;
        let mut s = open(&together)?;
        settle(&mut s)?;
        let reference = play(&mut s)?;
        for bias in ["memory", "cpu"] {
            std::env::set_var("OSCAIRN_SHARING", bias);
            let mut s = session(FRAMES)?;
            s.import_performance(&together, &[], &[])?;
            settle(&mut s)?;
            assert_eq!((engines(&s), shared(&s).len()), (1, 3), "sharing for {bias}: {:?}", shared(&s));
            alike(&reference, &play(&mut s)?, "imported");
        }
        std::env::set_var("OSCAIRN_SHARING", "memory");
    }
    Ok(())
}

/// A synth playing alone here is joined by an imported part's and by a Sound's, where parts share; apart, neither is.
#[test]
fn an_import_and_a_sound_join_the_synth_playing_alone() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = begin("shared-joined")?;
    let [synth] = bundle(&home, [synth])?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        // The second part of `separately`: its keys and values.
        let one = home.path(&format!("one-{name}"));
        let mut s = session(FRAMES)?;
        separately(&mut s, &synth, 3)?;
        let second = part_id(&s, 1)?;
        let sound = s.save_part_as_sound(second, &format!("One {name}"), false)?.id;
        remove_first(&mut s, 1)?;
        let (last, node) = (part_id(&s, 1)?, synth_of(&s, 1)?);
        s.remove_part(last)?;
        s.remove(node, false)?;
        s.commit()?;
        s.save_performance(&one)?;

        let first = |sharing: &str| -> Res<Rig> {
            let mut s = session(FRAMES)?;
            separately(&mut s, &synth, 1)?;
            let part = part_id(&s, 0)?;
            s.set_part_input(part, keys_of(0, 3))?;
            s.commit()?;
            settle(&mut s)?;
            std::env::set_var("OSCAIRN_SHARING", sharing);
            Ok(s)
        };
        for how in ["imported", "a Sound"] {
            let mut heard = Vec::new();
            for sharing in ["cpu", "memory"] {
                let mut s = first(sharing)?;
                if how == "imported" {
                    s.import_performance(&one, &[], &[])?;
                } else {
                    let seat = s.add_part("Seat", keys_of(1, 3), None)?;
                    s.commit()?;
                    s.load_sound(seat, &sound)?;
                }
                settle(&mut s)?;
                let expected = if sharing == "memory" { (1, 2, 1) } else { (0, 0, 2) };
                assert_eq!((engines(&s), shared(&s).len(), instances(&mut s)), expected, "{how}, sharing for {sharing}: {:?}", shared(&s));
                heard.push(play(&mut s)?);
            }
            let [apart, joined] = heard.as_slice() else { return Err("two ways".into()) };
            alike(apart, joined, &format!("{how}, on the instance and on one of its own"));
        }
    }
    std::env::set_var("OSCAIRN_SHARING", "memory");
    Ok(())
}
