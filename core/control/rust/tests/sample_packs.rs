// SPDX-License-Identifier: AGPL-3.0-or-later
//! Samples and waveforms as item types kept by handlers (RFC 0023, docs/library-archive.md), across devices (each its own
//! data folder), ported from core/control/tests/sample_packs.cpp: the types package installs; an archive of samples made
//! from synthetic audio and a waveform naming two of them installs in its order; installing again adds nothing; a test
//! instrument resolves each sample and decodes its first block to the source's audio, in the engine and in a worker; a
//! Sound's export carries exactly the samples and waveform it uses, which a device with an empty store installs and plays
//! the same way; a Performance's export carries the required library of its plugin's package as published (#803). What the
//! C++ test checked of damaged samples and of waveforms whose id is not their name is in src/session/samples.rs.
//! Needs the samplepack tool (OSCAIRN_TEST_SAMPLEPACK) and the sample fixture (OSCAIRN_TEST_INSTRUMENT).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;
use common::{fixture_env, placements, Home};
use oscairn_control::files::library::LibraryQuery;
use oscairn_control::session::{ChainPlace, ExportSigning, PartInput};
use oscairn_control::Session;
use oscairn_package::rules::{platform, plugin_folder_name};
use oscairn_package::write::{bundle_digest, write};
use oscairn_package::{Container, Manifest};
use samplepack::waveform::{build, KeyBank, Waveform};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const TYPES: &str = "org.oscairn.sample-types";
const SAMPLE: &str = "org.oscairn.test.sample-fixture";

struct Sample {
    pcm: Vec<i16>,
    channels: usize,
    id: String,
    pack: PathBuf,
}

fn hex(id: &[u8]) -> String {
    id.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Audio unlike any other `seed`'s: a tone and some noise.
fn audio(seed: u32, frames: usize, channels: usize) -> Vec<i16> {
    let mut noise = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..frames * channels)
        .map(|i| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let tone = (9000.0 * ((i / channels) as f64 * (0.01 + 0.003 * f64::from(seed))).sin()).round() as i32;
            (tone + (noise >> 24) as i32 - 128) as i16
        })
        .collect()
}

/// A one-record pack in `folder` by the samplepack tool, named by the sample's id.
fn make(cli: &str, folder: &Path, seed: u32, frames: usize, channels: usize) -> Sample {
    let pcm = audio(seed, frames, channels);
    let id = hex(&samplepack::id::sample_id(44_100, channels as u8, &pcm));
    fs::create_dir_all(folder).unwrap();
    let wav = folder.join(format!("{id}.wav"));
    let data: Vec<u8> = pcm.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&44_100u32.to_le_bytes());
    out.extend_from_slice(&(44_100 * channels as u32 * 2).to_le_bytes());
    out.extend_from_slice(&(channels as u16 * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    fs::write(&wav, out).unwrap();
    let pack = folder.join(format!("{id}.osp"));
    assert!(Command::new(cli).args(["pack", "-o"]).arg(&pack).arg(&wav).output().unwrap().status.success(), "samplepack pack");
    fs::remove_file(wav).unwrap();
    Sample { pcm, channels, id, pack }
}

/// A waveform naming `ids`, one key bank each across the keyboard, written to `folder` as <id>.owf.
fn waveform(folder: &Path, ids: &[&str]) -> (PathBuf, String) {
    let banks: Vec<KeyBank> = (0..ids.len())
        .map(|i| KeyBank { key_lo: i as u8 * 12, key_hi: i as u8 * 12 + 11, vel_lo: 1, vel_hi: 127, root: i as u8 * 12 + 6, sample: i as u16, ..KeyBank::default() })
        .collect();
    let keys: Vec<[u8; 32]> = ids.iter().map(|id| std::array::from_fn(|b| u8::from_str_radix(&id[2 * b..2 * b + 2], 16).unwrap())).collect();
    let mut out = vec![0u8; 20 + 72 * ids.len() + 4096];
    let len = build(&banks, &keys, &mut out).unwrap();
    out.truncate(len);
    let id = hex(&Waveform::parse(&out).unwrap().id());
    let file = folder.join(format!("{id}.owf"));
    fs::create_dir_all(folder).unwrap();
    fs::write(&file, out).unwrap();
    (file, id)
}

/// What the fixture says it decoded: "<frames> <hash>" for what the first 1024 frames of channel 0 hold.
fn expected(s: &Sample) -> String {
    let block: Vec<i16> = (0..1024).map_while(|i| s.pcm.get(i * s.channels).copied()).collect();
    let mut h = 1_469_598_103_934_665_603u64;
    for v in &block {
        for b in 0..2 {
            h ^= u64::from((*v as u16 >> (8 * b)) as u8);
            h = h.wrapping_mul(1_099_511_628_211);
        }
    }
    format!("{} {h:016x}", block.len())
}

fn decoded(report: &Path) -> std::collections::BTreeMap<String, String> {
    fs::read_to_string(report).unwrap_or_default().lines().filter_map(|l| l.split_once(' ')).map(|(id, rest)| (id.to_owned(), rest.to_owned())).collect()
}

/// A library package of `id`: the sample types, and `files` as the items they are (samples and waveforms by extension).
fn archive(file: &Path, types: &Path, files: &[&Path], depends: Option<(&str, &str)>, with_types: bool) {
    let stage = file.with_extension("stage");
    let _ = fs::remove_dir_all(&stage);
    if with_types {
        copy_tree(types, &stage.join("Types").join(TYPES));
    }
    for f in files {
        let kind = if f.extension().is_some_and(|e| e == "osp") { "sample" } else { "waveform" };
        let to = stage.join(format!("Items/{TYPES}.{kind}")).join(f.file_name().unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(f, to).unwrap();
    }
    let id = file.file_stem().unwrap().to_str().unwrap();
    let deps = depends.map_or(String::new(), |(d, v)| format!(r#","dependencies":{{"packages":[{{"id":"{d}","version":"{v}"}}]}}"#));
    let text = format!(
        r#"{{"format":"oscairn.package","version":4,"id":"{id}","name":"{id}","release":"1.0.0"{deps},"plugins":[],"parts":[{{"role":"required","listing":{{"sha256":"{:064}","size":1}},"installed":1,"kind":"library","id":"{id}","version":"1.0.0","name":"{id}","items":[]}}]}}"#,
        1
    );
    write(file, &Manifest::parse(text.as_bytes()).unwrap(), &[stage], None).unwrap();
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            fs::copy(e.path(), target).unwrap();
        }
    }
}

/// The instrument's package: a build part, and a required library "init" holding the types and these files.
fn plugin_package(file: &Path, fixture: &Path, types: &Path, files: &[&Path]) {
    let dir = file.parent().unwrap();
    let (build_dir, init) = (dir.join("plugin.build"), dir.join("plugin.init"));
    fs::create_dir_all(&build_dir).unwrap();
    fs::copy(fixture, build_dir.join(fixture.file_name().unwrap())).unwrap();
    copy_tree(types, &init.join("Types").join(TYPES));
    for f in files {
        let kind = if f.extension().is_some_and(|e| e == "osp") { "sample" } else { "waveform" };
        let to = init.join(format!("Items/{TYPES}.{kind}")).join(f.file_name().unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(f, to).unwrap();
    }
    let leaf = fixture.file_name().unwrap().to_str().unwrap();
    let plugin = format!(r#"{{"format":"clap","id":"{SAMPLE}","version":"1""#);
    let text = format!(
        r#"{{"format":"oscairn.package","version":4,"id":"org.oscairn.test.instrument","name":"Instrument","release":"1.0.0","license":"MIT","plugins":[{plugin},"name":"Sample fixture"}}],"parts":[{{"kind":"build","role":"required","platform":"{}","license":"MIT","listing":{{"sha256":"{:064}","size":1}},"installed":1,"builds":[{plugin},"path":"{leaf}","sha256":"{}","signatures":[]}}]}},{{"kind":"library","role":"required","id":"init","version":"1.0.0","name":"Init","listing":{{"sha256":"{:064}","size":1}},"installed":1,"items":[]}}]}}"#,
        platform(),
        1,
        bundle_digest(&build_dir.join(leaf)).unwrap(),
        2
    );
    write(file, &Manifest::parse(text.as_bytes()).unwrap(), &[build_dir, init], None).unwrap();
}

/// The files of an archive's parts, in the order its listings give them.
fn carried(file: &Path) -> Vec<String> {
    let c = Container::open(file).unwrap();
    let m = Manifest::parse(c.manifest()).unwrap();
    m.parts
        .iter()
        .flat_map(|p| {
            let bytes = c.blob_bytes(&p.listing, p.listing_size).unwrap();
            oscairn_package::listing::Listing::parse(&bytes).unwrap().files.into_iter().map(|f| f.path).collect::<Vec<_>>()
        })
        .collect()
}

/// The ids of the samples a device's packs hold, with each one's offset, by the samplepack tool.
fn held(cli: &str, at: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut packs: Vec<_> = fs::read_dir(at.join("assets/samples")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "osp")).collect();
    packs.sort();
    for pack in packs {
        let listed = Command::new(cli).arg("list").arg(&pack).output().unwrap();
        for line in String::from_utf8_lossy(&listed.stdout).lines().filter(|l| !l.starts_with('#')) {
            let mut words = line.split_whitespace();
            if let (Some(id), Some(offset)) = (words.next(), words.next()) {
                if id.len() == 64 {
                    out.push((id.to_owned(), offset.parse().unwrap()));
                }
            }
        }
    }
    out
}

fn device(home: &Home, name: &str) -> (Session, PathBuf) {
    let at = home.0.join(name);
    fs::create_dir_all(&at).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &at);
    let mut s = Session::new(48_000.0, 64).unwrap();
    s.use_own_assets();
    (s, at)
}

fn tools() -> Option<(String, String)> {
    let cli = std::env::var("OSCAIRN_TEST_SAMPLEPACK").ok().filter(|p| !p.is_empty());
    let fixture = std::env::var("OSCAIRN_TEST_INSTRUMENT").ok().filter(|p| !p.is_empty());
    if cli.is_none() || fixture.is_none() {
        eprintln!("OSCAIRN_TEST_SAMPLEPACK or OSCAIRN_TEST_INSTRUMENT not set: skipped");
    }
    cli.zip(fixture)
}

#[test]
fn samples_and_a_waveform_install_in_their_archives_order_and_play_on_another_device() {
    let Some((cli, fixture)) = tools() else { return };
    let home = Home::new("sample-packs").unwrap();
    let types = Path::new(env!("CARGO_MANIFEST_DIR")).join("../types").join(TYPES);
    let input = home.0.join("in");
    let s: Vec<Sample> = (0..7u32).map(|i| make(&cli, &input, i + 1, 2500 + 900 * i as usize, if i == 0 { 2 } else { 1 })).collect();
    let (wave_file, wave) = waveform(&input, &[&s[2].id, &s[3].id]);
    let report = home.0.join("report.txt");
    fixture_env("OSCAIRN_SAMPLE_FIXTURE_REPORT", Some(report.to_str().unwrap()));

    let types_archive = home.0.join("org.oscairn.sample-types.olib");
    archive(&types_archive, &types, &[], None, true);
    let (content, more) = (home.0.join("content.olib"), home.0.join("more.olib"));
    archive(&content, &types, &[&s[1].pack, &s[0].pack, &wave_file, &s[2].pack, &s[3].pack], None, true);
    archive(&more, &types, &[&s[2].pack, &s[4].pack], None, true);
    let export = home.0.join("export.olib");

    // A sample package that needs the types package and does not carry the types: refused, naming it, on a device without
    // it; installed once the types package is, and the types package stays while it is needed.
    {
        let (mut z, _) = device(&home, "z");
        let bare = home.0.join("bare.olib");
        archive(&bare, &types, &[&s[0].pack], Some((TYPES, "1.0.0")), false);
        let why = format!("{:?}", z.install_archive(bare.to_str().unwrap(), true, &[], true, None).unwrap_err());
        assert!(why.contains("no item type this device knows") && why.contains(&format!("{TYPES} 1.0.0")), "without the types package, a sample package is refused naming it: {why}");
        z.install_archive(types_archive.to_str().unwrap(), true, &[], true, None).unwrap();
        let done = z.install_archive(bare.to_str().unwrap(), true, &[], true, None).unwrap();
        assert!(done.notes.is_empty(), "with it, the sample package installs: {:?}", done.notes);
        let kept = z.uninstall_package(TYPES, "", &[], false, false, false).unwrap_err();
        assert!(kept.contains("used by bare"), "and the types package stays while it is needed: {kept}");
        z.uninstall_package("bare", "", &[], false, false, false).unwrap();
        z.uninstall_package(TYPES, "", &[], false, false, false).unwrap();
    }

    let wave_uses = format!("sample:{},sample:{},waveform:{wave}", s[0].id, s[1].id);
    let sound;
    {
        let (mut a, at) = device(&home, "a");
        a.install_archive(types_archive.to_str().unwrap(), true, &[], true, None).unwrap();
        let known: Vec<String> = a.library_types().unwrap().into_iter().map(|t| t.id).collect();
        assert!(known.contains(&format!("{TYPES}.sample")) && known.contains(&format!("{TYPES}.waveform")), "the types package installs both types: {known:?}");
        a.install_archive(content.to_str().unwrap(), false, &[], true, None).unwrap();
        let ids = held(&cli, &at);
        assert_eq!(ids.len(), 4, "four samples installed");
        // The archive's order is its listing's, by path (RFC 0050): the samples' files are named by their IDs.
        let mut listed = [&s[1], &s[0], &s[2], &s[3]];
        listed.sort_by(|x, y| x.pack.file_name().cmp(&y.pack.file_name()));
        let offsets: Vec<u64> = listed.iter().map(|x| ids.iter().find(|(id, _)| *id == x.id).unwrap().1).collect();
        assert!(offsets.windows(2).all(|w| w[0] < w[1]), "in the archive's order: {offsets:?}");
        assert!(at.join(format!("assets/waveforms/{wave}.owf")).exists(), "the waveform installed");
        let size: u64 = fs::read_dir(at.join("assets/samples")).unwrap().flatten().map(|e| e.metadata().unwrap().len()).sum();
        a.install_archive(content.to_str().unwrap(), false, &[], true, None).unwrap();
        let again: u64 = fs::read_dir(at.join("assets/samples")).unwrap().flatten().map(|e| e.metadata().unwrap().len()).sum();
        assert!(held(&cli, &at).len() == 4 && again == size, "installing again adds nothing");
        a.install_archive(more.to_str().unwrap(), false, &[], true, None).unwrap();
        let after = held(&cli, &at);
        assert!(after.len() == 5 && after.iter().any(|(id, _)| *id == s[4].id), "a second archive adds only its new sample");

        // A Sound of the instrument, which loads it as a sampler would: two samples and the waveform's two.
        let mut results = Vec::new();
        for (name, worker, hosts) in placements() {
            common::place(&worker, hosts);
            fixture_env("OSCAIRN_SAMPLE_FIXTURE_REFS", Some(&wave_uses));
            let mut p = Session::new(48_000.0, 64).unwrap();
            p.use_own_assets();
            let node = p.add("sampler", &fixture, SAMPLE).unwrap();
            fixture_env("OSCAIRN_SAMPLE_FIXTURE_REFS", None);
            let part = p.add_part("Keys", PartInput::default(), None).unwrap();
            p.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
            p.commit().unwrap();
            let id = p.save_part_as_sound(part, &format!("Uses samples {name}"), false).unwrap().id;
            let _ = fs::remove_file(&report);
            let other = p.add_part("More keys", PartInput::default(), None).unwrap();
            p.commit().unwrap();
            p.load_sound(other, &id).unwrap();
            let got = decoded(&report);
            assert_eq!(got.len(), 5, "the instrument decoded four samples ({name}): {got:?}");
            assert_eq!(got["pid"] != std::process::id().to_string(), !worker.is_empty(), "it ran in a worker when the test says so, else in the engine's process ({name})");
            for x in [&s[0], &s[1], &s[2], &s[3]] {
                assert_eq!(got[&x.id], expected(x), "sample {} decodes to its audio ({name})", &x.id[..8]);
            }
            results.push(id);
        }
        common::place("", 0);
        sound = results.remove(0);
        assert!(a.export_library_item(&sound, export.to_str().unwrap(), false, &ExportSigning::default()).unwrap().is_empty());
        let files: Vec<String> = carried(&export).into_iter().filter(|f| f.starts_with(&format!("Items/{TYPES}."))).collect();
        let mut want = vec![
            format!("Items/{TYPES}.sample/{}.osp", s[0].id),
            format!("Items/{TYPES}.sample/{}.osp", s[1].id),
            format!("Items/{TYPES}.waveform/{wave}.owf"),
            format!("Items/{TYPES}.sample/{}.osp", s[2].id),
            format!("Items/{TYPES}.sample/{}.osp", s[3].id),
        ];
        let mut got = files.clone();
        got.sort();
        want.sort();
        assert!(got == want && files.last().is_some_and(|f| f.starts_with(&format!("Items/{TYPES}.waveform/"))), "the export carries exactly the samples and waveform the Sound uses, samples first: {files:?}");
    }
    // A device with an empty store: the export installs, the types with it, and the Sound plays its samples.
    {
        let (mut b, at) = device(&home, "b");
        b.install_archive(export.to_str().unwrap(), false, &[], true, None).unwrap();
        assert!(held(&cli, &at).len() == 4 && at.join(format!("assets/waveforms/{wave}.owf")).exists(), "the export installs its four samples and the waveform");
        let sounds = b.library_query(&LibraryQuery { kind: "sound".into(), ..LibraryQuery::default() }).unwrap().items;
        assert_eq!(sounds.len(), 1, "its Sound is in the library");
        let _ = fs::remove_file(&report);
        let part = b.add_part("Keys", PartInput::default(), None).unwrap();
        b.commit().unwrap();
        b.load_sound(part, &sounds[0].item.id).unwrap();
        let got = decoded(&report);
        for x in [&s[0], &s[1], &s[2], &s[3]] {
            assert_eq!(got[&x.id], expected(x), "on the other device, sample {} decodes to its audio", &x.id[..8]);
        }
    }
    // A plugin's package whose required library holds samples and a waveform: installed, they are in the device's stores and no
    // longer loose files. A Performance playing the plugin carries that library whole all the same (#803).
    {
        let (package, song) = (home.0.join("instrument.olib"), home.0.join("song.olib"));
        plugin_package(&package, Path::new(&fixture), &types, &[&s[1].pack, &s[2].pack, &s[3].pack, &wave_file]);
        let (mut c, at) = device(&home, "c");
        c.install_archive(package.to_str().unwrap(), true, &[], true, None).unwrap();
        assert!(held(&cli, &at).len() == 3 && at.join(format!("assets/waveforms/{wave}.owf")).exists(), "the package's samples and waveform are in the stores");
        assert!(!at.join("Libraries/init/Items").exists(), "and no longer in its library's folder");
        let store = at.join("Plugins/clap").join(plugin_folder_name(SAMPLE, "1")).join(platform()).join(Path::new(&fixture).file_name().unwrap());
        let node = c.add("keys", store.to_str().unwrap(), SAMPLE).unwrap();
        let part = c.add_part("Keys", PartInput::default(), None).unwrap();
        c.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
        c.commit().unwrap();
        let performance = c.save_performance_to_library("Song", false).unwrap();
        let notes = c.export_library_item(&performance, song.to_str().unwrap(), false, &ExportSigning::default()).unwrap();
        assert!(notes.is_empty(), "nothing is left out of the export: {notes:?}");
        let (mut d, at) = device(&home, "d");
        d.install_archive(song.to_str().unwrap(), false, &[], true, None).unwrap();
        assert!(held(&cli, &at).len() == 3 && at.join(format!("assets/waveforms/{wave}.owf")).exists(), "and a device without the package gets them from it");
        assert!(at.join("Libraries/init/library.json").exists(), "with the library that holds them");
    }
    fixture_env("OSCAIRN_SAMPLE_FIXTURE_REPORT", None);
}
