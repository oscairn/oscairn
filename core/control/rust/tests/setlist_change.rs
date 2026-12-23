// SPDX-License-Identifier: AGPL-3.0-or-later
//! The change from one setlist entry to the next (RFC 0021), ported from core/control/tests/setlist_change.cpp: the audio
//! thread allocates and frees nothing while a held note plays on across the change, loaded at the cue and prepared ahead,
//! and the last Performance's plugins are freed once rung out. Each Performance has eight parts of the shipped engines:
//! four Samplers each playing its own sample, four Basic Synths, each part through its own Delay context. The C++ test also
//! timed the change and read resident memory; those figures are a benchmark, not a check, and are not here (held_removed.rs
//! has the freed-once-rung-out count). Its own test binary: it counts allocations with a global allocator.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// Counts what a thread allocates and frees while COUNTING is set.
struct Counting;
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
thread_local!(static COUNTING: Cell<bool> = const { Cell::new(false) });
fn count() {
    if COUNTING.with(Cell::get) {
        ALLOCATIONS.fetch_add(1, SeqCst);
    }
}
#[allow(unsafe_code)] // an allocator is unsafe to write; the crate denies it elsewhere
// SAFETY: System's allocator, unchanged; only counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's layout, passed on.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        count();
        // SAFETY: memory System.alloc gave, with its layout.
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const FRAMES: usize = 128;
const PARTS: u32 = 8;
const SAMPLE_FRAMES: usize = 1 << 18;

/// A block of audio, from the audio thread's own calls: whether it sounded, and what it allocated.
fn run(s: &mut Rig, sounding: &mut bool) -> Res<u64> {
    s.service()?;
    let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
    let before = ALLOCATIONS.load(SeqCst);
    COUNTING.with(|c| c.set(true));
    let ok = s.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32);
    COUNTING.with(|c| c.set(false));
    assert!(ok, "render");
    *sounding = l.iter().any(|x| *x != 0.0);
    Ok(ALLOCATIONS.load(SeqCst) - before)
}

fn write_wav(path: &Path, samples: &[f32]) {
    let data: Vec<u8> = samples.iter().flat_map(|s| ((s * 32767.0) as i16).to_le_bytes()).collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&[1, 0, 1, 0]);
    out.extend_from_slice(&48_000u32.to_le_bytes());
    out.extend_from_slice(&96_000u32.to_le_bytes());
    out.extend_from_slice(&[2, 0, 16, 0]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).unwrap();
}

/// A Performance of eight parts saved at `file`; `variant` gives each its own samples and patches.
fn build(file: &str, variant: u32, synth: &str, sampler: &str, delay: &str, samples: &Path) -> Res {
    let mut s = session(FRAMES)?;
    s.use_own_assets();
    let mut engine = None;
    for i in 0..PARTS {
        let name = format!("{variant}-{i}");
        let instrument = s.add(&format!("instrument {name}"), if i % 2 == 1 { synth } else { sampler }, "")?;
        let fx = match engine {
            Some(source) => s.add_effect_context(&format!("delay {name}"), source)?,
            None => *engine.insert(s.add(&format!("delay {name}"), delay, "")?),
        };
        let part = s.add_part(&format!("Part {name}"), PartInput::default(), None)?;
        s.insert_into_part(part, 0, instrument, ChainPlace::default())?;
        s.insert_into_part(part, 1, fx, ChainPlace::default())?;
        s.commit()?;
        let sound = if i % 2 == 1 {
            s.prepare_sound(instrument, &format!("Saw {name}"), &[(4, f64::from(1 + variant)), (5, f64::from(3 + i))], "", "", "", "", "")
        } else {
            let asset = s.import_asset(samples.join(format!("sample-{variant}-{i}.wav")).to_str().unwrap())?;
            let sfz = format!("<region> sample={} ampeg_release=0.2", asset.path);
            s.prepare_sound(instrument, &format!("Sample {name}"), &[], "", "", &sfz, &asset.library, "")
        }
        .map_err(|e| e.message)?;
        assert!(s.select_sound(instrument, sound, -1).map_err(|e| e.message)?, "select a sound");
        assert!(s.set_parameter(fx, 1, 0.1 + 0.02 * f64::from(i))? && s.set_parameter(fx, 2, 0.3)?, "delay settings");
    }
    blocks(&mut s, FRAMES, 2)?;
    s.save_performance(file)
}

#[test]
fn the_audio_thread_allocates_nothing_across_a_change_loaded_at_the_cue_or_prepared_ahead() -> Res {
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let sampler = Path::new(&synth).with_file_name("oscairn-test-sampler.clap");
    if !sampler.exists() {
        eprintln!("oscairn-test-sampler.clap not beside the Basic Synth: skipped");
        return Ok(());
    }
    let home = Home::new("setlist-change")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let samples = home.0.join("samples");
    std::fs::create_dir_all(&samples).unwrap();
    for variant in 0..2u32 {
        for i in (0..PARTS).step_by(2) {
            let wave: Vec<f32> = (0..SAMPLE_FRAMES).map(|f| 0.3 * ((f as u32 * (3 + i + variant)) % 200) as f32 / 200.0 - 0.15).collect();
            write_wav(&samples.join(format!("sample-{variant}-{i}.wav")), &wave);
        }
    }
    let (a, b) = (home.path("a"), home.path("b"));
    let [synth, delay] = bundle(&home, [synth, delay])?;
    let sampler = bundle(&home, [sampler.to_str().unwrap().to_owned()])?;
    build(&a, 0, &synth, &sampler[0], &delay, &samples)?;
    build(&b, 1, &synth, &sampler[0], &delay, &samples)?;

    let mut s = session(FRAMES)?;
    s.use_own_assets();
    for ahead in [false, true] {
        for round in 0..3 {
            let (from, to) = if round % 2 == 1 { (&b, &a) } else { (&a, &b) };
            let mut sounding = false;
            s.load_performance(from, false)?;
            for _ in 0..20 {
                run(&mut s, &mut sounding)?;
            }
            s.note(true, 60, 1.0, 0)?;
            run(&mut s, &mut sounding)?;
            run(&mut s, &mut sounding)?;
            let mut allocated = 0;
            if ahead {
                assert!(s.prepare_performance(to)?, "prepared ahead");
                for _ in 0..20 {
                    allocated += run(&mut s, &mut sounding)?;
                }
            }
            s.load_performance(to, false)?;
            let mut rang = false;
            for _ in 0..100 {
                allocated += run(&mut s, &mut sounding)?;
                rang |= sounding;
            }
            assert!(rang, "the held note plays on through the change (ahead {ahead}, round {round})");
            assert_eq!(allocated, 0, "the audio thread allocates and frees nothing across the change (ahead {ahead}, round {round})");
            s.note(false, 60, 0.0, 0)?;
        }
    }
    Ok(())
}
