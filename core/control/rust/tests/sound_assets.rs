// SPDX-License-Identifier: AGPL-3.0-or-later
//! A sampler's assets in a Performance, ported from core/control/tests/sound_management.cpp: a Performance carries the
//! sample its sampler plays, so it plays after the original is moved and deleted (the bytes are in the store), and a
//! Performance whose asset is gone from the store is refused while the live graph keeps its revision and keeps rendering.
//! The C++ test did this with the LV2 eg-sampler (its sample property is in the LV2 test below, which needs that plugin);
//! here the shipped test sampler plays the same file. Typed property encoding is in src/rpc/properties.rs.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_control::session::{GRAPH_INPUT, GRAPH_OUTPUT};
use std::path::Path;

fn write_wav(path: &Path, level: f32, frames: usize) {
    let data: Vec<u8> = std::iter::repeat_n(((level * 32768.0) as i16).to_le_bytes(), frames).flatten().collect();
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

fn wavs(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(wavs(&path));
        } else if path.extension().is_some_and(|e| e == "wav") {
            found.push(path);
        }
    }
    found
}

/// The first sample of the next block with key 60 held.
fn first_sample(s: &mut Rig) -> Res<f32> {
    s.note(true, 60, 1.0, 0)?;
    let heard = block(s, 512)?.0;
    s.note(false, 60, 0.0, 0)?;
    Ok(heard[0])
}

#[test]
fn a_performance_carries_its_samplers_assets_and_a_missing_one_leaves_the_live_graph_alone() -> Res {
    let Some([plugin]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let sampler = Path::new(&plugin).with_file_name("oscairn-test-sampler.clap");
    if !sampler.exists() {
        eprintln!("oscairn-test-sampler.clap not beside the Basic Synth: skipped");
        return Ok(());
    }
    let home = Home::new("sound-assets")?;
    place("", 0);
    let [sampler] = bundle(&home, [sampler.to_str().unwrap().to_owned()])?;
    let (sample, saved, moved) = (home.0.join("test.wav"), home.path("performance"), home.path("moved"));
    write_wav(&sample, 0.25, 48_000);

    let mut a = session(512)?;
    a.use_own_assets();
    let n = a.add("sampler", &sampler, "")?;
    a.connect_notes(GRAPH_INPUT, n)?;
    a.connect_audio(n, GRAPH_OUTPUT)?;
    a.commit()?;
    let asset = a.import_asset(sample.to_str().unwrap())?;
    let sound = a.prepare_sound(n, "Test", &[], "", "", &format!("<region> sample={}", asset.path), &asset.library, "").map_err(|e| e.message)?;
    assert!(a.select_sound(n, sound, -1).map_err(|e| e.message)?);
    block(&mut a, 512)?;
    let heard = first_sample(&mut a)?;
    // The sampler's voice gain is .25 + .5 * velocity, and its sample .25.
    assert!((heard - 0.1875).abs() < 1e-3, "the sample plays: {heard}");
    a.save_performance(&saved)?;
    drop(a);
    std::fs::rename(&saved, &moved).unwrap();
    std::fs::remove_file(&sample).unwrap();

    let mut b = session(512)?;
    b.use_own_assets();
    b.load_performance(&moved, false)?;
    blocks(&mut b, 512, 2)?;
    assert!((first_sample(&mut b)? - heard).abs() < 1e-3, "the Performance carries the sampler's asset after the original is moved and removed");

    // The store's copies and the Performance's own are gone: the load is refused and the live graph stays.
    b.note(true, 60, 1.0, 0)?;
    block(&mut b, 512)?;
    let revision = b.revision();
    for dir in [Path::new(&moved).to_path_buf(), home.0.join("home")] {
        wavs(&dir).iter().for_each(|w| std::fs::remove_file(w).unwrap());
    }
    assert!(b.load_performance(&moved, false).is_err(), "a Performance whose asset is missing is refused");
    assert_eq!(b.revision(), revision, "the live graph is untouched");
    assert!((block(&mut b, 512)?.0[0] - heard).abs() < 1e-3, "and its sampler plays on, the note held through the refused load");
    Ok(())
}

/// The LV2 eg-sampler's sample is a path property: typed, confirmed by the plugin, played, and its state saved. Needs the
/// upstream bundle (OSCAIRN_TEST_LV2_SAMPLER, "upstream sampler.lv2" of the build that has OSCAIRN_LV2_SOURCE_DIR), so it
/// is skipped without it.
#[cfg(feature = "lv2")]
#[test]
fn the_lv2_sampler_takes_its_sample_as_a_typed_property_and_plays_it() -> Res {
    use oscairn_control::JsonRpc;
    let Some([bundle]) = fixtures(["OSCAIRN_TEST_LV2_SAMPLER"]) else { return Ok(()) };
    let home = Home::new("sound-lv2")?;
    place("", 0);
    let sample = home.path("test.wav");
    write_wav(Path::new(&sample), 0.25, 48_000);
    let mut s = session(512)?;
    s.use_own_assets(); // its saved state keeps the sample in the store, as in the engine
    let n = s.add("sampler", &bundle, "http://lv2plug.in/plugins/eg-sampler")?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    let mut rpc = JsonRpc::new();
    let address = r#""node":"sampler","uri":"http://lv2plug.in/plugins/eg-sampler#sample""#;
    let quoted = oscairn_control::json::quote(&sample);
    let mut call = |s: &mut Rig, method: &str, params: String| ask(&mut rpc, &mut s.s, method, &params);
    assert!(call(&mut s, "properties.list", r#"{"node":"sampler"}"#.into()).contains(r#""type":"path""#), "LV2 property metadata");
    assert!(call(&mut s, "properties.get", format!("{{{address}}}")).contains(r#""value":null"#), "unknown until confirmation");
    assert!(call(&mut s, "properties.set", format!(r#"{{{address},"value":{{"type":"string","value":{quoted}}}}}"#)).contains("-32005"), "declared property type enforced");
    assert!(call(&mut s, "properties.set", format!(r#"{{{address},"value":{{"type":"path","value":{quoted}}}}}"#)).contains(r#""accepted":true"#), "queue patch sample load");
    let mut confirmed = false;
    for _ in 0..2000 {
        block(&mut s, 512)?;
        confirmed = call(&mut s, "properties.get", format!("{{{address}}}")).contains(&quoted);
        if confirmed {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(confirmed, "plugin-confirmed file readback");
    assert!(call(&mut s, "properties.request", format!("{{{address}}}")).contains("-32602"), "refresh requires an advertised readable property");
    block(&mut s, 512)?;
    s.note(true, 60, 1.0, 0)?;
    assert_eq!(block(&mut s, 512)?.0[0], 0.25, "the property change affects the rendered sample");
    let state = home.path("saved");
    let reply = call(&mut s, "state.save", format!(r#"{{"node":"sampler","directory":{}}}"#, oscairn_control::json::quote(&state)));
    assert!(reply.contains(r#""saved":true"#), "wire portable state export: {reply}");
    assert!(Path::new(&state).join("state.ttl").exists(), "state saved");
    assert!(call(&mut s, "properties.get", r#"{"node":"sampler","uri":"missing"}"#.into()).contains("-32602"), "an unknown property is rejected");
    Ok(())
}
