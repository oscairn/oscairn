// SPDX-License-Identifier: AGPL-3.0-or-later
//! multi_sampler_load.cpp on the Rust Session: a Performance with several sampler parts on one sample pack still loads, and
//! its memory estimate holds. The shape of a stage Performance: four sampler parts, a fifth (an organ's), a synth part and
//! twelve effects, on one pack made by samplepack from generated audio, which a sampler instance reads and holds a decoded
//! copy of in its worker's private memory (the fixture reads the file; nothing is mapped, as the Oscairn Sampler reads its
//! packs). Shared (OSCAIRN_SHARING=memory) parts of one sampler share an instance, so one worker and one copy, which the
//! estimate counts in full and each further part at what its sound declares; apart (the default) each worker holds a copy
//! and each counts in full. Checks that each opens in workers, that neither estimate is below the memory its workers hold,
//! that an allowance under the shared one refuses the Performance, saying so, one above it opens it, and one between the two
//! opens the Performance saved apart with its sampler parts sharing an instance, said. Then a sampler that under-declares
//! its sound contexts, and one only ever loaded together with its parts.
//! Its own test binary: the environment, the data folder and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::json;
use oscairn_control::session::{Budget, ChainPlace, PartInput};
use oscairn_control::Session;
use std::path::Path;
use std::time::Duration;

const MIB: u64 = 1 << 20;
const DECODED: u64 = 12 * MIB; // what one sampler instance holds
const HOLDER: &str = "org.oscairn.test.pack-holder";

fn mib(bytes: u64) -> String {
    format!("{} MiB", bytes / MIB)
}
fn budget(allowance: u64) -> Budget {
    Budget { cpu: 0.9, memory: allowance, ..Budget::default() }
}

struct Fx {
    holder: String,
    synth: String,
    effect: String,
}
impl Fx {
    /// Four sampler parts (two insertion effects each), the organ's fifth (one), a synth part (three): twelve effects. One
    /// sampler alone (two effects) when `samplers` is 1.
    fn build(&self, s: &mut Session, samplers: usize) -> Res<usize> {
        let mut effects = 0;
        let mut part = |s: &mut Session, name: &str, path: &str, id: &str, inserts: usize| -> Res {
            let p = s.add_part(name, PartInput::default(), None)?;
            let n = s.add(name, path, id)?;
            s.insert_into_part(p, 0, n, ChainPlace::default())?;
            for i in 0..inserts {
                let fx = s.add(&format!("{name} effect {i}"), &self.effect, "org.kick.test.effect")?;
                s.insert_into_part(p, 1 + i as u32, fx, ChainPlace::default())?;
                effects += 1;
            }
            Ok(())
        };
        for i in 0..samplers {
            let name = if samplers == 1 { "Sampler".to_owned() } else if i < 4 { format!("Sampler {i}") } else { "Organ".to_owned() };
            part(s, &name, &self.holder, HOLDER, if samplers == 1 || i < 4 { 2 } else { 1 })?;
        }
        if samplers > 1 {
            part(s, "Synth", &self.synth, "org.oscairn.basic-synth", 3)?;
        }
        s.commit()?;
        Ok(effects)
    }
}
/// 600 blocks, then at rest for 200 ticks, as many as the control thread takes between two readings of the workers' memory, so
/// the figure the estimate keeps and what the workers hold, read after, are of the same state: no block played in between.
fn play(s: &mut Rig) -> Res {
    for _ in 0..600 {
        block(s, FRAMES)?;
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..200 {
        s.service()?;
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
/// What the workers hold in all, and how many there are; no plugin failed.
fn workers_hold(s: &Session) -> (u64, usize) {
    let status = s.session_status();
    assert!(status.failures.is_empty(), "no plugin failed: {}", failures(s));
    (status.workers.iter().map(|w| w.memory).sum(), status.workers.len())
}
/// The estimate of `file`, and what its samplers count in all; each at least `least`.
fn estimate(file: &str, least: u64) -> Res<(oscairn_control::session::Estimate, u64)> {
    let mut s = Session::new(48000.0, FRAMES as u32)?;
    s.set_budget(budget(0))?;
    let e = s.estimate(file)?;
    let mut samplers = 0;
    for c in e.plugins.iter().filter(|c| c.plugin == HOLDER) {
        samplers += c.memory;
        assert!(c.memory >= least, "a sampler counts at least what it holds, {}", mib(c.memory));
    }
    Ok((e, samplers))
}
/// Why a Performance does not open within `allowance`, or "".
fn open(s: &mut Rig, file: &str, allowance: u64) -> Res<String> {
    s.set_budget(budget(allowance))?;
    Ok(s.load_performance(file, false).err().unwrap_or_default())
}
fn fresh_session() -> Res<Rig> {
    let mut s = session(FRAMES)?;
    s.set_budget(budget(0))?;
    Ok(s)
}
/// `text` with every `"key":<digits>` set to `value`, or only the first after `entry`.
fn with_number(text: &str, entry: &str, key: &str, value: u64) -> String {
    let (head, tail) = text.split_at(text.find(entry).unwrap_or(0));
    let mark = format!("\"{key}\":");
    let Some(at) = tail.find(&mark) else { return text.to_owned() };
    let from = at + mark.len();
    let digits = tail[from..].bytes().take_while(u8::is_ascii_digit).count();
    format!("{head}{}{value}{}", &tail[..from], &tail[from + digits..])
}
/// The measurements file's record of the pack holder: (memory, perContext, sounds).
fn record(file: &Path) -> Res<(f64, f64, f64)> {
    let text = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let doc = json::parse(&text).ok_or("measurements are not JSON")?;
    match doc.member("plugins") {
        Some(json::Value::Object(all)) => {
            let (_, m) = all.iter().find(|(k, _)| k.contains("pack-holder")).ok_or("the pack holder is measured")?;
            Ok((number(m, "memory")?, number(m, "perContext").unwrap_or(0.0), number(m, "sounds").unwrap_or(0.0)))
        }
        other => Err(format!("plugins measured: {other:?}")),
    }
}

#[test]
#[cfg_attr(feature = "sanitized", ignore = "a sanitizer's own memory counts as the workers'")]
fn several_samplers_on_one_pack_load_and_their_estimate_holds() -> Res {
    let Some([holder, synth, effect, worker, cli]) =
        fixtures(["OSCAIRN_TEST_HOLDER", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_SAMPLEPACK"])
    else {
        return Ok(());
    };
    let home = Home::new("multi-sampler")?;
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place(&worker, 0);
    let fx = Fx { holder, synth, effect };
    // A pack of synthetic audio (about 3 s, stereo), read by every sampler instance.
    let pack = {
        let folder = home.0.join("pack");
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let (wav, pack) = (folder.join("sound.wav"), folder.join("sound.osp"));
        let frames = 3 * 44100usize;
        let mut noise = 2654435761u32.wrapping_add(1);
        let pcm: Vec<u8> = (0..frames * 2)
            .flat_map(|i| {
                noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                let v = (9000.0 * ((i / 2) as f64 * 0.013).sin()).round() as i32 + (noise >> 24) as i32 - 128;
                (v as i16).to_le_bytes()
            })
            .collect();
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((36 + pcm.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend([16, 0, 0, 0, 1, 0, 2, 0]);
        file.extend(44100u32.to_le_bytes());
        file.extend((44100u32 * 4).to_le_bytes());
        file.extend([4, 0, 16, 0]);
        file.extend(b"data");
        file.extend((pcm.len() as u32).to_le_bytes());
        file.extend(pcm);
        std::fs::write(&wav, file).map_err(|e| e.to_string())?;
        let made = std::process::Command::new(&cli).arg("pack").arg("-o").arg(&pack).arg(&wav).output().map_err(|e| e.to_string())?;
        assert!(made.status.success(), "samplepack pack: {}", String::from_utf8_lossy(&made.stderr));
        pack
    };
    std::env::set_var("OSCAIRN_HOLDER_PACK", &pack);
    fixture_env("OSCAIRN_HOLDER_PACK", Some(&pack.to_string_lossy()));
    fixture_env("OSCAIRN_HOLDER_BYTES", Some(&DECODED.to_string()));

    // What a sampler counts at when it plays alone: its instance's whole memory, measured.
    let mut alone = 0;
    {
        let mut s = fresh_session()?;
        fx.build(&mut s, 1)?;
        play(&mut s)?;
        alone = s.session_status().workers.iter().filter(|w| w.name == "Sampler").map(|w| w.memory).max().unwrap_or(alone);
    }
    assert!(alone >= DECODED, "a sampler alone holds its copy: {}", mib(alone));

    // Parts sharing an instance: one worker, one copy.
    fixture_env("OSCAIRN_SHARING", Some("memory"));
    let shared = home.path("shared");
    let held = {
        let mut s = fresh_session()?;
        assert_eq!(fx.build(&mut s, 5)?, 12, "twelve effects");
        play(&mut s)?;
        let (bytes, count) = workers_hold(&s);
        assert_eq!(count, 14, "one instance of the sampler, one of the synth, twelve effects");
        assert!(bytes >= DECODED, "the shared instance holds its copy: {}", mib(bytes));
        s.save_performance(&shared)?;
        bytes
    };
    let (e, samplers) = estimate(&shared, DECODED)?;
    println!("shared: estimate {}, its five samplers {}, one alone {}; the workers hold {}", mib(e.memory), mib(samplers), mib(alone), mib(held));
    assert!(samplers >= alone, "the shared instance counts in full: {} against {}", mib(samplers), mib(alone));
    assert!(samplers < 5 * alone, "five parts sharing one instance count less than five instances: {} against {}", mib(samplers), mib(5 * alone));
    assert!(e.memory >= held, "the estimate is not below what the workers hold: {} against {}", mib(e.memory), mib(held));
    // The estimate is what decides: an allowance under it refuses the Performance, one above it opens it.
    let refused = open(&mut fresh_session()?, &shared, e.memory / 2)?;
    assert!(refused.contains("of memory"), "an allowance of half the estimate refuses it, saying so: {refused}");
    let opened = open(&mut fresh_session()?, &shared, e.memory + 128 * MIB)?;
    assert!(opened.is_empty(), "an allowance above the estimate opens it: {opened}");

    // The same parts each in an instance of their own (the default): five copies in five workers, each counted.
    fixture_env("OSCAIRN_SHARING", None);
    let apart = home.path("apart");
    let held_apart = {
        let mut s = fresh_session()?;
        fx.build(&mut s, 5)?;
        play(&mut s)?;
        let (bytes, count) = workers_hold(&s);
        assert_eq!(count, 18, "an instance each");
        assert!(bytes >= 5 * DECODED, "five workers hold five copies: {}", mib(bytes));
        s.save_performance(&apart)?;
        bytes
    };
    let (f, samplers_apart) = estimate(&apart, DECODED)?;
    println!("apart: estimate {}, its five samplers {}; the workers hold {}", mib(f.memory), mib(samplers_apart), mib(held_apart));
    assert!(samplers_apart >= 5 * DECODED, "five private copies count five: {} against {}", mib(samplers_apart), mib(5 * DECODED));
    assert!(f.memory >= held_apart, "the estimate is not below what the workers hold: {} against {}", mib(f.memory), mib(held_apart));
    assert!(f.memory > e.memory, "private copies cost more than a shared instance");
    // Saved sharing and opened apart, it is split: the first instance holds all five sounds until the others have theirs.
    let (split, samplers_split) = estimate(&shared, DECODED)?;
    println!("split: estimate {}, its five samplers {}", mib(split.memory), mib(samplers_split));
    assert!(samplers_split >= samplers_apart + 4 * DECODED, "a split engine's sounds count twice while it opens: {} against {}", mib(samplers_split), mib(samplers_apart));
    assert!(open(&mut fresh_session()?, &shared, split.memory + 128 * MIB)?.is_empty(), "and it opens within its estimate");
    assert!(open(&mut fresh_session()?, &apart, f.memory + 128 * MIB)?.is_empty(), "and opens within its estimate");
    // An allowance between the two: apart it would not fit the memory, sharing it does, so it opens with its sampler parts on one
    // instance, said (a Performance must load), and its estimate is the shared one's.
    {
        let between = (e.memory + f.memory) / 2;
        let mut t = fresh_session()?;
        t.set_budget(budget(between))?;
        let g = t.estimate(&apart)?;
        assert!(g.fits && g.memory <= between, "between the two, its estimate is the shared layout's: {} within {}", mib(g.memory), mib(between));
        let why = t.load_performance(&apart, false).err().unwrap_or_default();
        assert!(why.is_empty(), "between the two, it opens: {why}");
        assert!(t.session_status().notices.iter().any(|n| n.contains("share an instance")), "and says its parts share an instance: {:?}", t.session_status().notices);
        let instances = t.engine_timing(false).instances.iter().filter(|i| i.plugin == HOLDER).count();
        assert_eq!(instances, 1, "its five sampler parts on one instance");
        let over = open(&mut fresh_session()?, &apart, e.memory / 2)?;
        assert!(over.contains("of memory"), "under the shared layout's estimate it is still refused, saying so: {over}");
    }

    // A sampler that under-declares its sound contexts (each holds `perContext`, declares 256 KiB): its further parts are priced
    // at what a context was measured to add once that is known, and before at 2.5 times its word (with its 1 MiB of samples:
    // 1.3 MiB), which covers `perContext` 2 MiB (a context then adds about 3 MB, 2.3 times its word) but not 6 MiB.
    fixture_env("OSCAIRN_SHARING", Some("memory"));
    fixture_env("OSCAIRN_HOLDER_BYTES", Some(&MIB.to_string()));
    fixture_env("OSCAIRN_HOLDER_CONTEXT_DECLARED", Some(&(256 * 1024).to_string()));
    for per_context in [2 * MIB, 6 * MIB] {
        let under = home.0.join(format!("under-{}", per_context / MIB));
        std::fs::create_dir_all(under.join("home")).map_err(|e| e.to_string())?;
        std::env::set_var("OSCAIRN_DATA_HOME", under.join("home")); // measured afresh
        fixture_env("OSCAIRN_HOLDER_CONTEXT_BYTES", Some(&per_context.to_string()));
        {
            let mut s = fresh_session()?;
            fx.build(&mut s, 1)?;
            play(&mut s)?; // its memory with one sound
        }
        // Built without the contexts' own memory: building leaves sounds behind for a while, which its worker's limit would refuse.
        fixture_env("OSCAIRN_HOLDER_CONTEXT_BYTES", None);
        let performance = under.join("performance").to_string_lossy().into_owned();
        {
            let mut s = session(FRAMES)?;
            fx.build(&mut s, 5)?;
            s.save_performance(&performance)?;
        }
        fixture_env("OSCAIRN_HOLDER_CONTEXT_BYTES", Some(&per_context.to_string()));
        // The Performance opened, as the estimate prices it: the sounds made while building it gone.
        let held_under = {
            let mut s = fresh_session()?;
            s.load_performance(&performance, false)?;
            play(&mut s)?;
            workers_hold(&s).0
        };
        let file = under.join("home/measurements.json");
        assert!(record(&file)?.1 >= 1.0, "a context's memory measured on the shared instance");
        let (learned, _) = estimate(&performance, MIB)?;
        println!("under-declared, {} a context: estimate {}, measured; the workers hold {}", mib(per_context), mib(learned.memory), mib(held_under));
        assert!(learned.memory >= held_under, "measured, the estimate is not below what the workers hold: {} against {}", mib(learned.memory), mib(held_under));
        if per_context > 2 * MIB {
            continue;
        }
        // As before any was measured.
        let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
        std::fs::write(&file, with_number(&text, "pack-holder", "perContext", 0)).map_err(|e| e.to_string())?;
        let (unlearned, _) = estimate(&performance, MIB)?;
        println!("under-declared, {} a context: estimate {}, not measured", mib(per_context), mib(unlearned.memory));
        assert!(unlearned.memory >= held_under, "not measured, the estimate is not below what the workers hold: {} against {}", mib(unlearned.memory), mib(held_under));
    }

    // The sampler never played alone: its five parts only ever loaded together, in one instance (a stage Performance on the
    // unit). Once it has been open its estimate is measured: the instance as it held its sounds, its parts measured, the
    // estimate not below what the workers held nor more than a margin above it.
    let together = home.0.join("together");
    std::fs::create_dir_all(together.join("home")).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_DATA_HOME", together.join("home"));
    fixture_env("OSCAIRN_HOLDER_CONTEXT_BYTES", None);
    let performance = together.join("performance").to_string_lossy().into_owned();
    {
        let mut s = session(FRAMES)?;
        fx.build(&mut s, 5)?;
        s.save_performance(&performance)?;
    }
    fixture_env("OSCAIRN_HOLDER_CONTEXT_BYTES", Some(&(2 * MIB).to_string()));
    let held_together = {
        let mut s = fresh_session()?;
        s.load_performance(&performance, false)?;
        play(&mut s)?;
        workers_hold(&s).0
    };
    let file = together.join("home/measurements.json");
    let (memory, _, sounds) = record(&file)?;
    assert!(memory >= 1.0 && sounds == 5.0, "the instance's memory measured with its five sounds: {memory}, {sounds}");
    let mut s = fresh_session()?;
    let e = s.estimate(&performance)?;
    let parts = e.plugins.iter().filter(|c| c.plugin == HOLDER).count();
    let measured = e.plugins.iter().filter(|c| c.plugin == HOLDER && c.measured).count();
    let margin = 4 * MIB;
    println!("together: estimate {}, {measured} of {parts} sampler parts measured; the workers hold {}", mib(e.memory), mib(held_together));
    assert!(parts == 5 && measured == 5, "the sampler's parts measured: {measured} of {parts}");
    assert!(e.memory >= held_together, "the estimate is not below what the workers hold: {} against {}", mib(e.memory), mib(held_together));
    assert!(e.memory <= held_together + margin, "nor more than {} above it: {} against {}", mib(margin), mib(e.memory), mib(held_together));
    drop(s);

    // The same Performance open, as budget.estimate without a folder, a plugin added and a load beside it count it. The unit's
    // TSO Carol Bells: its instance's record memory 44,134,400, sounds 5, perContext 0; each further part counted at its context's
    // and the instance's assets' declaration (9,912,720 bytes) on top of the instance. First that record (perContext 0, five
    // sounds), then a measurements file of an older version beside it, whose memory is read again and must change nothing.
    let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    std::fs::write(&file, with_number(&text, "pack-holder", "perContext", 10)).map_err(|e| e.to_string())?;
    let (_, per_context, sounds) = record(&file)?;
    assert!(per_context == 10.0 && sounds == 5.0, "the unit's record: memory, perContext, sounds 5");
    for pass in 0..2 {
        if pass == 1 {
            let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
            let text = with_number(&text, "\"version\"", "version", 5);
            std::fs::write(&file, with_number(&text, "pack-holder", "memory", 9_912_720)).map_err(|e| e.to_string())?;
        }
        let mut t = fresh_session()?;
        t.load_performance(&performance, false)?;
        play(&mut t)?;
        let held_open = workers_hold(&t).0;
        let open = t.estimate("")?;
        let (mut instance, mut further, mut guessed) = (0, 0, 0);
        for c in open.plugins.iter().filter(|c| c.plugin == HOLDER) {
            instance = instance.max(c.memory);
            further += usize::from(c.memory == 0);
            guessed += usize::from(!c.measured || c.memory == 9_912_720);
        }
        println!("together, open (pass {pass}): estimate {}, the instance {}, {further} further parts at nothing, {guessed} at a guess; the workers hold {}", mib(open.memory), mib(instance), mib(held_open));
        assert!(further == 4 && guessed == 0, "open, the instance counts once and its four further parts nothing: {further} at nothing, {guessed} at a guess");
        assert!(open.memory >= held_open, "open, the estimate is not below what the workers hold: {} against {}", mib(open.memory), mib(held_open));
        assert!(open.memory <= held_open + margin, "open, nor more than {} above it: {} against {}", mib(margin), mib(open.memory), mib(held_open));
    }
    for name in ["OSCAIRN_HOLDER_PACK", "OSCAIRN_HOLDER_BYTES", "OSCAIRN_HOLDER_CONTEXT_BYTES", "OSCAIRN_HOLDER_CONTEXT_DECLARED", "OSCAIRN_SHARING"] {
        fixture_env(name, None);
    }
    Ok(())
}
