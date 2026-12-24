// SPDX-License-Identifier: AGPL-3.0-or-later
//! The scan helper as the engine runs it. The CLAP answers beside a scan in this process are core/clap-host/rust/tests/host_fixtures.rs';
//! here are LV2, the presets flag, an item's metadata and each refusal's exit code.
//! OSCAIRN_TEST_MEMORY names the normal CLAP fixture, OSCAIRN_TEST_LV2 the LV2 test bundle; a case without its fixture is skipped.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use oscairn_clap_host::discovery::{decode, Scan};
use std::process::{Command, Output, Stdio};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oscairn-plugin-scan")).args(args).stdin(Stdio::null()).output().unwrap()
}
fn scan(args: &[&str]) -> Scan {
    let o = run(args);
    assert_eq!(o.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    decode(&o.stdout).unwrap()
}

#[test]
fn a_bad_command_line_is_refused() {
    for args in [&[][..], &["--worker"], &["--worker", "a", "b"], &["--extract", "audio"], &["--other", "a"]] {
        let o = run(args);
        assert!(o.status.code() == Some(2) && o.stdout.is_empty(), "{args:?}: {o:?}");
    }
}

#[test]
fn a_file_that_is_no_plugin_is_an_answered_failure() {
    let own = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    for path in [own, "/nonexistent.clap", "/nonexistent.lv2"] {
        let s = scan(&["--worker", path]);
        assert!(s.plugins.is_empty() && s.failures.len() == 1 && s.failures[0].path == path && !s.failures[0].message.is_empty(), "{path}: {s:?}");
    }
}

#[test]
fn presets_are_listed_when_asked_for() {
    let Ok(plugin) = std::env::var("OSCAIRN_TEST_MEMORY") else { return };
    let presets = |flag| scan(&[flag, &plugin]).plugins.iter().map(|p| p.presets.len()).sum::<usize>();
    assert_eq!(presets("--worker"), 0);
    assert!(presets("--presets") > 0);
}

#[test]
fn an_lv2_bundle_lists_its_plugins() {
    let Ok(bundle) = std::env::var("OSCAIRN_TEST_LV2") else { return };
    let s = scan(&["--worker", &bundle]);
    assert!(s.failures.is_empty() && s.plugins.len() == 19, "{} plugins, {:?}", s.plugins.len(), s.failures);
    let of = |id: &str| s.plugins.iter().find(|p| p.id == id).unwrap();
    let (effect, instrument) = (of("urn:oscairn:test:effect"), of("urn:oscairn:test:huge-size"));
    assert!(effect.name == "Oscairn effect fixture" && effect.path == bundle && effect.features == ["audio-effect"], "{effect:?}");
    assert!(instrument.name == "Large Atom fixture" && instrument.features == ["instrument"], "{instrument:?}");
}

#[test]
fn an_audio_file_gives_its_metadata_and_another_file_none() {
    let folder = std::env::temp_dir().join(format!("oscairn-plugin-scan-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("tone.wav");
    let data = [0u8; 4410 * 2]; // 0.1 s of mono 16-bit PCM
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + data.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(44100u32.to_le_bytes());
    wav.extend(88200u32.to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend((data.len() as u32).to_le_bytes());
    wav.extend(data);
    std::fs::write(&file, &wav).unwrap();
    let good = run(&["--extract", "audio", file.to_str().unwrap()]);
    std::fs::write(&file, b"no audio").unwrap();
    let (bad, unknown) = (run(&["--extract", "audio", file.to_str().unwrap()]), run(&["--extract", "other", file.to_str().unwrap()]));
    let _ = std::fs::remove_dir_all(&folder);
    let text = String::from_utf8_lossy(&good.stdout);
    assert!(good.status.success() && text.contains(r#""rate":44100"#) && text.contains(r#""channels":1"#), "{good:?}");
    for o in [bad, unknown] {
        assert!(o.status.code() == Some(1) && o.stdout.is_empty() && !o.stderr.is_empty(), "{o:?}");
    }
}
