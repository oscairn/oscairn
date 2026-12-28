// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-plugin-check, the tool, run on packages and on content, ported from core/control/tests/plugin_check_package.cpp
//! and plugin_check_content.cpp. Package: an item-picker naming an undeclared type, a plugin without
//! oscairn.item-choice/draft-1, one that refuses set_item(NULL), and an led naming a feed the plugin lacks are each refused,
//! with the reason. Content: the sample fixture is silent until it has content; --state and --asset, --library and --sound, and
//! --state-from (RFC 0043) pass or fail with the tool's own words.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, dead_code)] // the sample files are shared with other tests

mod common;
use common::Home;
use oscairn_control::json::quote;
use oscairn_control::session::{ChainPlace, PartInput};
use oscairn_control::Session;
use oscairn_package::rules::platform;
use oscairn_package::write::{bundle_digest, write};
use oscairn_package::Manifest;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

include!("common/sample_files.rs");

const TOOL: &str = env!("CARGO_BIN_EXE_oscairn-plugin-check");
const SAMPLE: &str = "org.oscairn.test.sample-fixture";

/// The tool's exit status and what it printed.
fn run(args: &[&str]) -> (bool, String) {
    let out = Command::new(TOOL).args(args).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn put(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn version_of(plugin: &str, id: &str) -> String {
    let mut s = Session::new(48000.0, 64).unwrap();
    s.add("synth", plugin, id).unwrap();
    let version = s.graph().nodes().next().unwrap().1.host.descriptor(|d| d.version.to_string_lossy().into_owned());
    version
}

struct Case {
    name: &'static str,
    plugin: &'static str,
    picker: &'static str,
    kind: &'static str,
    needle: &'static str,
    declare: bool,
    /// The feed an led on a second page names; empty: no led.
    feed: &'static str,
}

/// A format 4 package of the fixture whose layout has one item-picker; the type is declared by a library part if `declare`.
fn package(root: &Path, fixture: &Path, c: &Case) -> PathBuf {
    let (build, library) = (root.join(format!("{}-build", c.name)), root.join(format!("{}-library", c.name)));
    let file = fixture.file_name().unwrap().to_str().unwrap();
    put(&build.join(file), fs::read(fixture).unwrap());
    let lights = match c.feed {
        "" => String::new(),
        feed => format!(r#",{{"id":"lights","title":"Lights","elements":[{{"element":"led","feed":"{feed}","place":{{"x":0,"y":0,"w":1,"h":1}}}}]}}"#),
    };
    put(
        &build.join("Layouts/picker.json"),
        format!(
            r#"{{"format":"oscairn.layout","version":1,"screen":{{"mode":"full","min":{{"width":1,"height":1}}}},"pages":[{{"id":"main","title":"Main","elements":[{{"element":"item-picker","id":"{}","type":"{}","label":"Model"}}]}}{lights}]}}"#,
            c.picker, c.kind
        ),
    );
    if c.declare {
        put(
            &library.join("Types/org.kick.test/model.json"),
            r#"{"format":"oscairn.type","version":1,"id":"org.kick.test.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.kick.test.model"},"storage":"managed","folder":"Items/org.kick.test.model","identity":"id"}"#,
        );
    }
    let listing = |n: char| format!(r#""listing":{{"sha256":"{}{n}","size":1}}"#, "0".repeat(63));
    let plugin = format!(r#"{{"format":"clap","id":{},"version":{}"#, quote(c.plugin), quote(&version_of(fixture.to_str().unwrap(), c.plugin)));
    let mut parts = format!(
        r#"{{"kind":"build","role":"required","platform":{},"license":"MIT",{},"installed":1,"builds":[{plugin},"path":{},"sha256":{},"signatures":[]}}]}}"#,
        quote(&platform()),
        listing('1'),
        quote(file),
        quote(&bundle_digest(&build.join(file)).unwrap())
    );
    let mut folders = vec![build];
    if c.declare {
        parts += &format!(r#",{{"kind":"library","role":"required","id":"org.kick.test.types","version":"1","name":"Types",{},"installed":1,"items":[]}}"#, listing('2'));
        folders.push(library);
    }
    let manifest = format!(
        r#"{{"format":"oscairn.package","version":4,"id":"org.kick.test","name":"Picker test","release":"1.0.0","license":"MIT","plugins":[{plugin},"name":{}}}],"parts":[{parts}]}}"#,
        quote(c.plugin)
    );
    let archive = root.join(format!("{}.olib", c.name));
    write(&archive, &Manifest::parse(manifest.as_bytes()).unwrap(), &folders, None).unwrap();
    archive
}

#[test]
fn a_package_whose_item_picker_breaks_a_rule_is_refused() {
    let Some(fixture) = std::env::var_os("OSCAIRN_TEST_MEMORY").filter(|p| !p.is_empty()) else { return eprintln!("OSCAIRN_TEST_MEMORY not set: skipped") };
    let home = Home::new("check-package").unwrap();
    let cases = [
        Case { name: "type", plugin: "org.kick.test.stepped", picker: "primary", kind: "org.example.undeclared.model", needle: "not declared by the package or its dependencies", declare: false, feed: "" },
        Case { name: "extension", plugin: "org.kick.test.synth", picker: "primary", kind: "org.kick.test.model", needle: "does not answer oscairn.item-choice/draft-1", declare: true, feed: "" },
        Case { name: "set-item", plugin: "org.kick.test.stepped", picker: "unknown", kind: "org.kick.test.model", needle: "set_item(NULL) for picker \"unknown\" was refused", declare: true, feed: "" },
        // RFC 0051: an led (or a widget's data) naming a feed the plugin does not declare.
        Case { name: "feed", plugin: "org.kick.test.stepped", picker: "primary", kind: "org.kick.test.model", needle: "feed \"nowhere\" is not one of the plugin's oscairn.widget-data feeds", declare: true, feed: "nowhere" },
    ];
    for c in &cases {
        let archive = package(&home.0, Path::new(&fixture), c);
        let (ok, out) = run(&["--install", archive.to_str().unwrap(), "synth"]);
        assert!(!ok && out.contains("is valid") && out.contains(c.needle), "{} package is refused for {}\n{out}", c.name, c.needle);
    }
    // A feed the stepped fixture declares passes.
    let c = Case { name: "real-feed", plugin: "org.kick.test.stepped", picker: "primary", kind: "org.kick.test.model", needle: "", declare: true, feed: "curve" };
    let (_, out) = run(&["--install", package(&home.0, Path::new(&fixture), &c).to_str().unwrap(), "synth"]);
    assert!(out.contains("is valid") && !out.contains("widget-data feeds"), "a declared feed is taken\n{out}");
}

/// A sample pack of the one four-frame sample, named as the library names it.
fn sample_pack(folder: &Path) -> PathBuf {
    let file = folder.join(format!("{A}.osp"));
    put(&file, pack_file(PACK_PARTS));
    file
}

#[test]
fn content_makes_the_sample_fixture_play() {
    let Some(fixture) = std::env::var_os("OSCAIRN_TEST_INSTRUMENT").filter(|p| !p.is_empty()) else { return eprintln!("OSCAIRN_TEST_INSTRUMENT not set: skipped") };
    let (fixture, home) = (fixture.to_str().unwrap().to_owned(), Home::new("check-content").unwrap());
    let pack = sample_pack(&home.0.join("in"));
    let (state, missing, notes) = (home.0.join("state"), home.0.join("missing"), home.0.join("notes.txt"));
    fs::write(&state, format!("sample:{A}\n")).unwrap();
    fs::write(&missing, format!("sample:{}\n", "a".repeat(64))).unwrap();
    fs::write(&notes, "x").unwrap();
    let (state, missing, notes) = (state.to_str().unwrap(), missing.to_str().unwrap(), notes.to_str().unwrap());
    let asset = format!("{A}={}", pack.display());
    let on = |extra: &[&str]| run(&[&[fixture.as_str(), SAMPLE, "synth"][..], extra].concat());

    let (ok, out) = on(&[]);
    assert!(!ok && out.contains("FAIL: plays: rms 0.000000"), "silent with no content: fails\n{out}");
    let (ok, out) = on(&["--state", state, "--asset", &asset]);
    for line in ["PASSED", "ok: plays: rms", "ok: plays as saved: rms", "ok: plays there: rms", "ok: opens from the plugin store"] {
        assert!(ok && out.contains(line), "state and asset: {line}\n{out}");
    }
    let (ok, out) = on(&["--state", state]);
    assert!(!ok && out.contains("did not produce sound"), "a state naming a sample that is not installed fails\n{out}");
    let (ok, out) = on(&["--state", missing, "--asset", &asset]);
    assert!(!ok && out.contains("the content (state and assets) did not produce sound"), "a state naming another sample fails, saying so\n{out}");
    let (ok, out) = on(&["--asset", &format!("notes={notes}")]);
    assert!(!ok && out.contains("only samples (.osp) and waveforms (.owf)"), "another kind of file is refused\n{out}");

    // The same with the Sound: made on a device of its own, exported, played by the tool through the save, the export and a fresh store.
    let (sound, archive) = make_sound(&home, &fixture, &pack);
    let (ok, out) = on(&["--library", &archive, "--sound", &sound]);
    for line in ["PASSED", "ok: the plugin installs in the store as a package", "ok: the library installs", "ok: plays: rms", "ok: plays as saved: rms", "ok: plays there: rms"] {
        assert!(ok && out.contains(line), "--library and --sound: {line}\n{out}");
    }
    let (ok, out) = on(&["--library", &archive, "--sound", "0000000000000000"]);
    assert!(!ok && out.contains("no such Sound"), "a Sound the library lacks is refused\n{out}");

    // --state-from: version 2 against version 1, on content that plays.
    let Some(v2) = Path::new(&fixture).with_file_name("oscairn-sample-fixture-v2.clap").to_str().filter(|p| Path::new(p).exists()).map(str::to_owned) else {
        return eprintln!("the sample fixture's version 2 is not beside the fixture: --state-from skipped");
    };
    let next = |extra: &[&str]| run(&[&[v2.as_str(), SAMPLE, "synth", "--state-from", fixture.as_str(), "1"][..], extra].concat());
    let (ok, out) = next(&[]);
    assert!(!ok && out.contains("the test state is silent in 1"), "--state-from on the silent defaults fails, saying so\n{out}");
    let (ok, out) = next(&["--state", state, "--asset", &asset]);
    assert!(ok && out.contains("PASSED") && out.contains("ok: the given state: opens in 2"), "--state-from with --state and --asset: plays in both versions\n{out}");
    let (ok, out) = next(&["--library", &archive, "--sound", &sound]);
    assert!(ok && out.contains("PASSED") && out.contains("ok: the library installs"), "--state-from with --library and --sound: the Sound plays in both versions\n{out}");
}

/// A Sound of the fixture made on a device of its own: the sample installed as a sample package installs it, the fixture loaded
/// with a state naming it (OSCAIRN_SAMPLE_FIXTURE_REFS), the part saved as a Sound and exported. Its ID and the archive.
fn make_sound(home: &Home, fixture: &str, pack: &Path) -> (String, String) {
    let stage = home.0.join("stage");
    let kind = "org.oscairn.sample-types.sample";
    let types = Path::new(env!("CARGO_MANIFEST_DIR")).join("../types/org.oscairn.sample-types");
    for file in ["sample.json", "waveform.json"] {
        put(&stage.join("Types/org.oscairn.sample-types").join(file), fs::read(types.join(file)).unwrap());
    }
    put(&stage.join(format!("Items/{kind}/{A}.osp")), fs::read(pack).unwrap());
    let manifest = format!(
        r#"{{"format":"oscairn.package","version":4,"id":"samples","name":"samples","release":"1","plugins":[],"parts":[{{"kind":"library","role":"required","id":"samples","version":"1","name":"samples","listing":{{"sha256":"{}1","size":1}},"installed":1,"items":[]}}]}}"#,
        "0".repeat(63)
    );
    let samples = home.0.join("samples.olib");
    write(&samples, &Manifest::parse(manifest.as_bytes()).unwrap(), &[stage], None).unwrap();
    fs::create_dir_all(home.0.join("mk")).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", home.0.join("mk"));
    let mut mk = Session::new(48000.0, 64).unwrap();
    mk.install_archive(samples.to_str().unwrap(), false, &[], true, None).unwrap();
    common::fixture_env("OSCAIRN_SAMPLE_FIXTURE_REFS", Some(&format!("sample:{A}")));
    let node = mk.add("plugin", fixture, SAMPLE).unwrap();
    common::fixture_env("OSCAIRN_SAMPLE_FIXTURE_REFS", None);
    let part = mk.add_part("Keys", PartInput::default(), None).unwrap();
    mk.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    mk.commit().unwrap();
    let sound = mk.save_part_as_sound(part, "Init", false).unwrap().id;
    let archive = home.path("sound.olib");
    mk.export_library_item(&sound, &archive, false, &Default::default()).unwrap();
    assert!(!sound.is_empty(), "a Sound of the fixture is made");
    (sound, archive)
}

/// A 64-bit little-endian Mach-O of `filetype` (2 a program, 8 a bundle) with one LC_LOAD_DYLIB of `library`. The library
/// check reads Mach-O on every host, so these stand for this platform's module whatever it is.
fn mach_o(filetype: u32, library: &str) -> Vec<u8> {
    let size = (24 + library.len() + 1).div_ceil(8) * 8;
    let mut command = vec![0u8; size];
    command[..4].copy_from_slice(&0xcu32.to_le_bytes());
    command[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    command[8..12].copy_from_slice(&24u32.to_le_bytes());
    command[24..24 + library.len()].copy_from_slice(library.as_bytes());
    let mut header = vec![0u8; 32];
    header[..4].copy_from_slice(&0xfeedfacfu32.to_le_bytes());
    header[4..8].copy_from_slice(&0x0100000cu32.to_le_bytes());
    header[12..16].copy_from_slice(&filetype.to_le_bytes());
    header[16..20].copy_from_slice(&1u32.to_le_bytes());
    header[20..24].copy_from_slice(&(size as u32).to_le_bytes());
    [header, command].concat()
}

/// The manifest of one plugin build (`bundle`) for this platform whose `ui` names `path`.
fn ui_manifest(bundle: &Path, path: &str) -> String {
    let plugin = r#"{"format":"clap","id":"org.example.ui","version":"1""#;
    let ui = format!(r#""ui":{{"modules":[{{"platforms":[{}],"path":{}}}],"modes":[{{"id":"full","min":[960,560]}}]}}"#, quote(&platform()), quote(path));
    format!(
        r#"{{"format":"oscairn.package","version":4,"id":"org.example.ui","name":"UI test","release":"1","license":"MIT","plugins":[{plugin},"name":"UI",{ui}}}],"parts":[{{"kind":"build","role":"required","platform":{},"listing":{{"sha256":"{}1","size":1}},"installed":1,"builds":[{plugin},"path":"ui.clap","sha256":{},"signatures":[]}}]}}]}}"#,
        quote(&platform()),
        "0".repeat(63),
        quote(&bundle_digest(bundle).unwrap())
    )
}

/// Files of a build part beside its bundle: each path and its bytes.
type Files<'a> = Vec<(&'a str, Vec<u8>)>;

/// A package of that plugin with `files` in its build part beside the bundle.
fn ui_package(root: &Path, name: &str, path: &str, files: &[(&str, Vec<u8>)]) -> PathBuf {
    let build = root.join(format!("{name}-build"));
    put(&build.join("ui.clap"), b"not loaded: the UI checks come first");
    for (f, bytes) in files {
        put(&build.join(f.replace("{platform}", &platform())), bytes);
    }
    let archive = root.join(format!("{name}.olib"));
    write(&archive, &Manifest::parse(ui_manifest(&build.join("ui.clap"), path).as_bytes()).unwrap(), &[build], None).unwrap();
    archive
}

#[test]
fn a_packages_ui_module_is_checked_before_it_installs() {
    let home = Home::new("check-ui").unwrap();
    let system = "/usr/lib/libSystem.B.dylib";
    let brew = "/opt/homebrew/lib/libfftw3.3.dylib";
    let module = "ui/{platform}/ui";
    let at = format!("ui/{}/ui", platform());
    let cases: [(&str, Files, String); 4] = [
        ("library", vec![(module, mach_o(8, system))], format!("FAIL: the UI module {at} is not an executable program, for org.example.ui")),
        ("script", vec![(module, b"#!/bin/sh\nexit 0\n".to_vec())], format!("FAIL: the UI module {at} is not an executable program")),
        (
            "brew",
            vec![(module, mach_o(2, brew))],
            format!("FAIL: the UI module {at} of org.example.ui loads only the system's libraries and its own: {at}: {brew}"),
        ),
        (
            "beside",
            vec![(module, mach_o(2, system)), ("ui/{platform}/helper.dylib", mach_o(6, brew))],
            format!("FAIL: the UI module {at} of org.example.ui loads only the system's libraries and its own: ui/{}/helper.dylib: {brew}", platform()),
        ),
    ];
    for (name, files, needle) in &cases {
        let (ok, out) = run(&["--install", ui_package(&home.0, name, module, files).to_str().unwrap(), "synth"]);
        assert!(!ok && out.contains(needle.as_str()), "{name}: refused, saying {needle}\n{out}");
    }
    let (_, out) = run(&["--install", ui_package(&home.0, "good", module, &[(module, mach_o(2, system))]).to_str().unwrap(), "synth"]);
    assert!(
        out.contains(&format!("ok: the UI module {at} of org.example.ui loads only the system's libraries and its own")) && !out.contains("FAIL: the UI"),
        "a good module passes\n{out}"
    );
    // A module the part does not hold, and a hostile path: refused when the package is read.
    let (ok, out) = run(&["--install", ui_package(&home.0, "missing", module, &[]).to_str().unwrap(), "synth"]);
    assert!(!ok && out.contains(&format!("build part has no UI module {at} for org.example.ui")), "a missing module\n{out}");
    // A package folder holding only its manifest: no writer packs that path, the reader refuses it before anything else.
    let hostile = home.0.join("hostile");
    put(&hostile.join("library.json"), ui_manifest(&home.0.join("good-build/ui.clap"), "ui/../../../etc/x"));
    let (ok, out) = run(&["--install", hostile.to_str().unwrap(), "synth"]);
    assert!(!ok && out.contains("a module's path is not a plain path") && !out.contains("ok: the UI"), "a hostile path is refused\n{out}");
}
