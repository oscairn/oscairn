// SPDX-License-Identifier: AGPL-3.0-or-later
//! The corpus (RFC 0050 step 1): a valid package written by write.rs, then each refusal as one
//! change to it, re-signed so that the rule under test is what refuses, not the signature; and
//! cheap fuzzing: random bytes changed in the container, the manifest and a listing never panic,
//! and nothing changed is accepted unless what it stages is exactly what was signed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
use crate::container::Container;
use crate::manifest::{AssetNeed, Build, Item, Kind, Manifest, Part, Plugin};
use crate::read::{read, read_manifest, PartState, Selection};
use crate::signing::{app_message, build_message, Key};
use crate::update::{self, Update};
use crate::write::{bundle_digest, signature_json, write};
use crate::zip::{Writer, Zip};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const LINUX: &str = "linux-arm64";
const MAC: &str = "macos-arm64";
static N: AtomicU32 = AtomicU32::new(0);
const FUZZ: &[u8] = b"{}[]\":,0123456789.-eE \\ntrufalsx";

struct Temp(PathBuf);
impl Temp {
    fn new() -> Temp {
        let p = std::env::temp_dir().join(format!("oscairn-package-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn key() -> Key {
    Key::from_seed(&[7; 32])
}

fn put(root: &Path, path: &str, bytes: &[u8]) {
    let p = root.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

fn part(kind: Kind) -> Part {
    Part {
        kind,
        optional: false,
        listing: String::new(),
        listing_size: 0,
        installed: 0,
        platform: String::new(),
        id: String::new(),
        version: String::new(),
        name: String::new(),
        license: String::new(),
        source_url: String::new(),
        source_revision: String::new(),
        builds: Vec::new(),
        items: Vec::new(),
        sha256: String::new(),
        signatures: Vec::new(),
    }
}

fn item(kind: &str, id: &str, path: &str) -> Item {
    Item { kind: kind.into(), id: id.into(), name: id.into(), path: path.into(), signatures: Vec::new() }
}

/// The valid package: two platforms' builds (a folder bundle and a file), an asset library with a
/// file large enough to be its own blob, an init library, an optional example library and the
/// license texts; with `big`, a chunked file too. Signed by key() unless `signed` is false.
fn valid(t: &Path, big: bool, signed: bool) -> PathBuf {
    let src = t.join("src");
    let k = key();
    put(&src, "linux/test.clap/Contents/plugin.so", b"\x7fELF linux build");
    put(&src, "linux/test.clap/Contents/Info.plist", b"<plist/>");
    put(&src, "mac/test.clap", b"\xcf\xfa\xed\xfe mac build");
    // The UI module fixture_ui declares for each platform, beside its build.
    put(&src, "linux/ui/linux-arm64/test-ui", b"linux ui");
    put(&src, "mac/ui/macos-arm64/test-ui", b"mac ui");
    put(&src, "assets/Voicings/a.json", b"{\"a\":1}");
    put(&src, "assets/Voicings/b.json", b"{\"b\":2}");
    put(&src, "assets/Tables/big.bin", &vec![3u8; (1 << 20) + 7]);
    if big {
        let mut data = vec![0u8; (16 << 20) + 5];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        put(&src, "assets/Tables/huge.bin", &data);
    }
    put(&src, "init/Sounds/Init/sound.json", b"{\"format\":\"oscairn.sound\"}");
    put(&src, "examples/Performances/Demo/performance.json", b"{\"format\":\"oscairn.performance\"}");
    put(&src, "examples/Performances/Demo/nodes/1.bin", b"state");
    put(&src, "licenses/COPYING", b"AGPL text");
    let mut builds = Vec::new();
    for (platform, folder) in [(LINUX, "linux"), (MAC, "mac")] {
        let digest = bundle_digest(&src.join(folder).join("test.clap")).unwrap();
        let sig = k.sign(&build_message("clap", "org.example.test", "1.2.0", platform, &digest));
        let mut p = part(Kind::Build);
        p.platform = platform.into();
        p.builds.push(Build {
            format: "clap".into(),
            id: "org.example.test".into(),
            version: "1.2.0".into(),
            path: "test.clap".into(),
            sha256: String::new(),
            signatures: vec![sig],
            cpu: 0.05,
            memory: 1 << 20,
        });
        builds.push(p);
    }
    let mut assets = part(Kind::Assets);
    (assets.id, assets.version, assets.name, assets.license) =
        ("org.example.test.voicings".into(), "1.0.0".into(), "Voicings".into(), "AGPL-3.0-or-later".into());
    let mut init = part(Kind::Library);
    (init.id, init.version, init.name) = ("org.example.test.init".into(), "1.2.0".into(), "Init".into());
    init.items.push(item("sound", "init", "Sounds/Init"));
    let mut examples = part(Kind::Library);
    (examples.id, examples.version, examples.name, examples.optional) = ("org.example.test.examples".into(), "1.2.0".into(), "Examples".into(), true);
    examples.items.push(item("performance", "demo", "Performances/Demo"));
    let mut parts = builds;
    parts.extend([assets, init, examples, part(Kind::Licenses)]);
    let m = Manifest {
        id: "org.example.test".into(),
        name: "Test".into(),
        release: "1.2.0".into(),
        license: "AGPL-3.0-or-later".into(),
        source_url: "https://example.com/test".into(),
        source_revision: "v1.2.0".into(),
        requires_oscairn: None,
        dependencies: Vec::new(),
        models_for: None,
        plugins: vec![Plugin {
            format: "clap".into(),
            id: "org.example.test".into(),
            version: "1.2.0".into(),
            name: "Test".into(),
            opens_state_from: "1.0".into(),
            sound_changes: String::new(),
            assets: vec![AssetNeed { id: "org.example.test.voicings".into(), version: "1.0.0".into() }],
            ui: Some(fixture_ui()),
        }],
        parts,
    };
    let folders: Vec<PathBuf> = ["linux", "mac", "assets", "init", "examples", "licenses"].iter().map(|f| src.join(f)).collect();
    let out = t.join("test.olib");
    write(&out, &m, &folders, signed.then_some(&k)).unwrap();
    out
}

/// The container unpacked into a folder: the same tree.
fn fixture_ui() -> crate::ui::Ui {
    use crate::ui::{Elements, Mode, Module, Ui};
    Ui {
        modules: vec![Module { platforms: vec!["linux-arm64".into(), "macos-arm64".into()], path: "ui/{platform}/test-ui".into(), memory: 80_000_000 }],
        modes: vec![
            Mode { id: "full".into(), min: (960, 560), preferred: (1280, 660), responsive: true, focus_map: true },
            Mode { id: "compact".into(), min: (480, 270), preferred: (480, 270), responsive: false, focus_map: false },
        ],
        prefer_custom: true,
        elements: Some(Elements::Oscairn),
        inputs: vec!["notes".into(), "transport".into()],
    }
}

fn unpack(zip: &Path, to: &Path) {
    let z = Zip::open(zip, 1 << 20).unwrap();
    for e in &z.entries {
        let mut bytes = Vec::new();
        z.read(e, |d| {
            bytes.extend_from_slice(d);
            Ok(())
        })
        .unwrap();
        put(to, &e.name, &bytes);
    }
}

fn blob_path(folder: &Path, hash: &str) -> PathBuf {
    folder.join("blobs").join(&hash[..2]).join(hash)
}

fn put_blob(folder: &Path, bytes: &[u8]) -> (String, u64) {
    let h = crate::sha256(bytes);
    put(folder, &format!("blobs/{}/{h}", &h[..2]), bytes);
    (h, bytes.len() as u64)
}

fn manifest(folder: &Path) -> Value {
    serde_json::from_slice(&fs::read(folder.join("library.json")).unwrap()).unwrap()
}

/// Writes the manifest's bytes and signs them again.
fn set_manifest_bytes(folder: &Path, bytes: &[u8]) {
    fs::write(folder.join("library.json"), bytes).unwrap();
    fs::write(folder.join("library.sig"), signature_json(&key(), bytes)).unwrap();
}

fn set_manifest(folder: &Path, m: &Value) {
    set_manifest_bytes(folder, serde_json::to_string(m).unwrap().as_bytes());
}

fn listing(folder: &Path, m: &Value, part: usize) -> Value {
    serde_json::from_slice(&fs::read(blob_path(folder, m["parts"][part]["listing"]["sha256"].as_str().unwrap())).unwrap()).unwrap()
}

/// Replaces a part's listing (stored under its new hash) and signs the manifest naming it.
fn set_listing(folder: &Path, part: usize, l: &Value) {
    let mut m = manifest(folder);
    let (h, n) = put_blob(folder, serde_json::to_string(l).unwrap().as_bytes());
    m["parts"][part]["listing"] = json!({"sha256": h, "size": n});
    set_manifest(folder, &m);
}

fn everything() -> Selection {
    Selection { platform: Some(LINUX.into()), optional: vec!["org.example.test.examples".into()], ..Selection::default() }
}

fn try_read(source: &Path, t: &Path, sel: &Selection) -> crate::Result<crate::Package> {
    let into = t.join(format!("staged-{}", N.fetch_add(1, Ordering::Relaxed)));
    let r = Container::open(source).and_then(|c| read(&c, &into, sel));
    if r.is_err() {
        assert!(!into.exists(), "a refused read leaves its folder behind");
    }
    r
}

fn refused(source: &Path, t: &Path, sel: &Selection, needle: &str) {
    match try_read(source, t, sel) {
        Ok(_) => panic!("accepted, but should be refused for: {needle}"),
        Err(crate::Error::Refused(why)) => assert!(why.contains(needle), "refused for {why:?}, not {needle:?}"),
        Err(e) => panic!("failed with {e}, not refused for {needle:?}"),
    }
}

/// A fresh folder copy of the valid package.
fn folder(t: &Path, olib: &Path) -> PathBuf {
    let f = t.join(format!("pkg-{}", N.fetch_add(1, Ordering::Relaxed)));
    unpack(olib, &f);
    f
}

#[test]
fn a_valid_package_reads_from_an_archive_and_a_folder_and_stages_every_file() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let p = try_read(&olib, &t.0, &everything()).unwrap();
    assert_eq!(p.signer(), crate::signing::key_id(&key().public_key()));
    assert_eq!(p.manifest_sha256, crate::sha256(Container::open(&olib).unwrap().manifest()));
    assert!(p.claim_signed(&p.manifest.plugins[0]));
    assert_eq!(p.manifest.plugins[0].ui, Some(fixture_ui()), "the plugin's UI block is written and read back whole");
    assert_eq!(p.manifest.parts.len(), 6);
    for (state, folder) in p.parts.iter().zip(["linux", "mac", "assets", "init", "examples", "licenses"]) {
        let PartState::Read { root, listing } = state else { panic!("{folder} not read") };
        for f in &listing.files {
            assert_eq!(fs::read(root.join(&f.path)).unwrap(), fs::read(t.0.join("src").join(folder).join(&f.path)).unwrap(), "{folder}/{}", f.path);
        }
    }
    // Packs, a whole blob, and the one-file and folder bundles.
    let PartState::Read { listing, .. } = &p.parts[2] else { panic!() };
    assert_eq!(listing.packs.len(), 1);
    assert!(listing.files.iter().any(|f| f.travel == crate::listing::Travel::Whole));
    let f = folder(&t.0, &olib);
    assert!(try_read(&f, &t.0, &everything()).is_ok());
    // Desktops add hidden files to folders: they are not the package's.
    put(&f, ".DS_Store", b"x");
    assert!(try_read(&f, &t.0, &everything()).is_ok());
}

#[test]
fn the_same_files_make_the_same_bytes() {
    let (a, b) = (Temp::new(), Temp::new());
    assert_eq!(fs::read(valid(&a.0, false, true)).unwrap(), fs::read(valid(&b.0, false, true)).unwrap());
}

#[test]
fn a_large_file_travels_in_chunks() {
    let t = Temp::new();
    let olib = valid(&t.0, true, true);
    let p = try_read(&olib, &t.0, &everything()).unwrap();
    let PartState::Read { listing: read, root } = &p.parts[2] else { panic!() };
    let huge = read.files.iter().find(|f| f.path == "Tables/huge.bin").unwrap();
    let crate::listing::Travel::Chunks(chunks) = &huge.travel else { panic!("not chunked") };
    assert_eq!(chunks.len(), 2);
    assert_eq!(fs::read(root.join("Tables/huge.bin")).unwrap(), fs::read(t.0.join("src/assets/Tables/huge.bin")).unwrap());
    // A changed chunk, and a chunk count that does not fit the size.
    let f = folder(&t.0, &olib);
    let bytes = fs::read(blob_path(&f, &chunks[1])).unwrap();
    fs::write(blob_path(&f, &chunks[1]), bytes.iter().map(|b| b ^ 1).collect::<Vec<_>>()).unwrap();
    refused(&f, &t.0, &everything(), "not what its listing says");
    let f = folder(&t.0, &olib);
    let m = manifest(&f);
    let mut l = listing(&f, &m, 2);
    let at = l["files"].as_array().unwrap().iter().position(|x| x["path"] == "Tables/huge.bin").unwrap();
    l["files"][at]["chunks"].as_array_mut().unwrap().pop();
    set_listing(&f, 2, &l);
    refused(&f, &t.0, &everything(), "chunks do not match its size");
}

#[test]
fn an_archive_made_for_one_device_and_parts_left_out() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let f = folder(&t.0, &olib);
    let m = manifest(&f);
    // The macOS build part's listing and blobs left out, the manifest and signature unchanged.
    let mac = listing(&f, &m, 1);
    fs::remove_file(blob_path(&f, m["parts"][1]["listing"]["sha256"].as_str().unwrap())).unwrap();
    for blob in mac["files"].as_array().unwrap().iter().chain(mac["packs"].as_array().unwrap()) {
        let _ = fs::remove_file(blob_path(&f, blob["sha256"].as_str().unwrap()));
    }
    let p = try_read(&f, &t.0, &everything()).unwrap();
    assert!(matches!(p.parts[1], PartState::Absent));
    refused(&f, &t.0, &Selection { platform: Some(MAC.into()), ..everything() }, "it may be the archive made for another device");
    // Optional parts may be left out unless chosen; required ones never.
    let ex = m["parts"][4]["listing"]["sha256"].as_str().unwrap();
    fs::remove_file(blob_path(&f, ex)).unwrap();
    assert!(try_read(&f, &t.0, &Selection { platform: Some(LINUX.into()), ..Selection::default() }).is_ok());
    refused(&f, &t.0, &everything(), "does not have the library part org.example.test.examples");
    refused(&f, &t.0, &Selection { optional: vec!["nope".into()], ..Selection::default() }, "no optional part nope");
    fs::remove_file(blob_path(&f, m["parts"][2]["listing"]["sha256"].as_str().unwrap())).unwrap();
    refused(&f, &t.0, &Selection::default(), "does not have the assets part org.example.test.voicings");
    // A part whose listing is there must be whole, needed or not.
    let f = folder(&t.0, &olib);
    let m = manifest(&f);
    let l = listing(&f, &m, 1);
    fs::remove_file(blob_path(&f, l["packs"][0]["sha256"].as_str().unwrap())).unwrap();
    refused(&f, &t.0, &Selection::default(), "a blob it does not have");
}

#[test]
fn signatures() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let other = Temp::new();
    let unsigned = valid(&other.0, false, false);
    let p = try_read(&unsigned, &t.0, &Selection::default()).unwrap();
    assert!(p.signature.is_none() && !p.claim_signed(&p.manifest.plugins[0]));
    assert_eq!(p.signer(), "unsigned");
    // The manifest changed under its signature.
    let f = folder(&t.0, &olib);
    let mut bytes = fs::read(f.join("library.json")).unwrap();
    bytes.pop();
    fs::write(f.join("library.json"), &bytes).unwrap();
    refused(&f, &t.0, &Selection::default(), "its signature does not verify");
    // Another key's signature over it is still a signature over it: the trust store judges the key.
    let f = folder(&t.0, &olib);
    let bytes = fs::read(f.join("library.json")).unwrap();
    fs::write(f.join("library.sig"), signature_json(&Key::from_seed(&[9; 32]), &bytes)).unwrap();
    let p = try_read(&f, &t.0, &Selection::default()).unwrap();
    assert!(!p.claim_signed(&p.manifest.plugins[0]), "a claim is kept only from a build signer's manifest signature");
    for (sig, why) in [
        ("{", "not valid JSON"),
        ("[]", "not an object"),
        (&format!("{{\"key\":\"{}\",\"signature\":\"00\"}}", key().public_key()), "a malformed signature"),
        (&format!("{{\"key\":\"{}\",\"signature\":\"{}\",\"x\":1}}", key().public_key(), "0".repeat(128)), "field the format does not have"),
        (&" ".repeat(4097), "over 4 KiB"),
    ] {
        fs::write(f.join("library.sig"), sig).unwrap();
        refused(&f, &t.0, &Selection::default(), why);
    }
    // A build signature that is not over this build.
    let f = folder(&t.0, &olib);
    let mut m = manifest(&f);
    m["parts"][0]["builds"][0]["signatures"][0]["signature"] = json!(m["parts"][1]["builds"][0]["signatures"][0]["signature"]);
    set_manifest(&f, &m);
    refused(&f, &t.0, &Selection::default(), "a build's signature does not verify");
}

type Change = Box<dyn Fn(&mut Value)>;

fn change(f: impl Fn(&mut Value) + 'static) -> Change {
    Box::new(f)
}

#[test]
fn a_part_carries_its_own_license_and_source() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let f = folder(&t.0, &olib);
    let mut m = manifest(&f);
    m["parts"][0]["license"] = json!("GPL-3.0-only");
    m["parts"][0]["source"] = json!({"url": "https://example.com/other", "revision": "v2.0"});
    set_manifest(&f, &m);
    let p = try_read(&f, &t.0, &everything()).unwrap();
    let own = &p.manifest.parts[0];
    assert_eq!((own.license.as_str(), own.source_url.as_str(), own.source_revision.as_str()), ("GPL-3.0-only", "https://example.com/other", "v2.0"));
    // A part without its own keeps the manifest's: no license or source of its own here.
    assert_eq!((p.manifest.parts[1].license.as_str(), p.manifest.parts[1].source_url.as_str()), ("", ""));
    assert_eq!(p.manifest.license, "AGPL-3.0-or-later");
    // The writer writes what the reader read.
    let written = crate::write::manifest_json(&p.manifest);
    assert!(written.contains(r#""license":"GPL-3.0-only","source":{"url":"https://example.com/other","revision":"v2.0"}"#), "{written}");
}

#[test]
fn every_manifest_rule_refuses() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let base = folder(&t.0, &olib);
    let original = manifest(&base);
    let cases: Vec<(&str, Change)> = vec![
        ("an archive from an older Oscairn", change(|m| m["format"] = json!("oscairn.library"))),
        ("not an Oscairn package", change(|m| m["format"] = json!("oscairn.other"))),
        ("its version is not 4", change(|m| m["version"] = json!(3))),
        ("its version is not 4", change(|m| m["version"] = json!("4"))),
        ("its version is not 4", change(|m| m["version"] = json!(4.0))),
        ("field the format does not have: kind", change(|m| m["kind"] = json!("plugin"))),
        ("`id` is missing", change(|m| m.as_object_mut().unwrap().remove("id").map(drop).unwrap_or(()))),
        ("`name` is missing or not text", change(|m| m["name"] = json!(5))),
        ("its ID, release or name is wrong", change(|m| m["id"] = json!("../x"))),
        ("its ID, release or name is wrong", change(|m| m["release"] = json!("1.0 beta"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("n".repeat(129)))),
        ("its license is too long", change(|m| m["license"] = json!("M".repeat(257)))),
        ("its source is not an https:// address", change(|m| m["source"]["url"] = json!("http://example.com"))),
        ("its source is not an https:// address", change(|m| m["source"]["revision"] = json!(""))),
        ("its source is not an https:// address", change(|m| m["source"]["revision"] = json!("a b"))),
        ("its source is not an https:// address", change(|m| m["parts"][0]["source"] = json!({"url": "http://example.com", "revision": "v2"}))),
        ("its source is not an https:// address", change(|m| m["parts"][0]["source"] = json!({"url": "https://example.com", "revision": ""}))),
        ("a build part's license is too long", change(|m| m["parts"][0]["license"] = json!("M".repeat(257)))),
        (
            "its plugin builds, under AGPL-3.0-or-later, come without their source",
            change(|m| {
                m.as_object_mut().unwrap().remove("source");
                m["parts"][0]["license"] = json!("AGPL-3.0-or-later");
            }),
        ),
        ("the user's own sample library", change(|m| m["parts"][2]["id"] = json!("User"))),
        ("field the format does not have: assets", change(|m| m["dependencies"] = json!({"assets": []}))),
        ("the package itself", change(|m| m["dependencies"] = json!({"packages": [{"id": "org.example.test", "version": "1"}]}))),
        ("named twice", change(|m| m["dependencies"] = json!({"packages": [{"id": "a.b", "version": "1"}, {"id": "a.b", "version": "2"}]}))),
        ("a package dependency is wrong", change(|m| m["dependencies"] = json!({"packages": [{"id": "a.b", "version": "1", "repository": "ftp://x"}]}))),
        (
            "more than 256 package dependencies",
            change(|m| m["dependencies"] = json!({"packages": (0..257).map(|n| json!({"id": format!("d{n}"), "version": "1"})).collect::<Vec<_>>()})),
        ),
        ("a plugin's format, ID or version is wrong", change(|m| m["plugins"][0]["format"] = json!("vst3"))),
        ("a plugin's format, ID or version is wrong", change(|m| m["plugins"][0]["id"] = json!("org.example test"))),
        ("a plugin's format, ID or version is wrong", change(|m| m["plugins"][0]["version"] = json!("1.2.0\u{2028}build"))),
        ("a plugin's format, ID or version is wrong", change(|m| m["plugins"][0]["id"] = json!("x".repeat(257)))),
        ("a plugin's name is wrong", change(|m| m["plugins"][0]["name"] = json!("Gig\nFake"))),
        ("a plugin's name is wrong", change(|m| m["plugins"][0]["name"] = json!("Gig\u{202E}Fake"))),
        ("a plugin's name is wrong", change(|m| m["plugins"][0]["name"] = json!("Gig\u{200B}Fake"))),
        ("a plugin's name is wrong", change(|m| m["plugins"][0]["name"] = json!("Gig\u{E0041}Fake"))),
        ("a plugin's name is wrong", change(|m| m["plugins"][0]["name"] = json!("x".repeat(129)))),
        (
            "a plugin listed twice",
            change(|m| {
                let p = m["plugins"][0].clone();
                m["plugins"].as_array_mut().unwrap().push(p);
            }),
        ),
        ("the UI of org.example.test has a field the format does not have: scale", change(|m| m["plugins"][0]["ui"]["scale"] = json!(2))),
        ("the UI of org.example.test: `prefer` is custom or generated", change(|m| m["plugins"][0]["ui"]["prefer"] = json!("own"))),
        ("the UI of org.example.test: a size is a width and a height", change(|m| m["plugins"][0]["ui"]["modes"][1]["min"] = json!([480, 0]))),
        ("the UI of org.example.test: a module's path is not a plain path", change(|m| m["plugins"][0]["ui"]["modules"][0]["path"] = json!("../ui"))),
        ("the UI of org.example.test is not an object", change(|m| m["plugins"][0]["ui"] = json!("custom"))),
        (
            "the UI of org.example.test has a module for windows-x86_64, where the package has no build of it",
            change(|m| m["plugins"][0]["ui"]["modules"][0]["platforms"] = json!(["linux-arm64", "macos-arm64", "windows-x86_64"])),
        ),
        ("within the package's ui/ folder", change(|m| m["plugins"][0]["ui"]["modules"][0]["path"] = json!("{platform}/test-ui"))),
        ("the linux-arm64 build part has no UI module ui/linux-arm64/other-ui for org.example.test", change(|m| m["plugins"][0]["ui"]["modules"][0]["path"] = json!("ui/{platform}/other-ui"))),
        (
            "soundChanges without opensStateFrom",
            change(|m| {
                m["plugins"][0].as_object_mut().unwrap().remove("opensStateFrom");
                m["plugins"][0]["soundChanges"] = json!("brighter");
            }),
        ),
        (
            "an LV2 plugin",
            change(|m| {
                m["plugins"][0]["format"] = json!("lv2");
                for part in 0..2 {
                    m["parts"][part]["builds"][0]["format"] = json!("lv2");
                    m["parts"][part]["builds"][0]["path"] = json!("test.lv2");
                }
            }),
        ),
        ("dotted numbers", change(|m| m["plugins"][0]["opensStateFrom"] = json!("1.0-beta"))),
        ("newer than its version", change(|m| m["plugins"][0]["opensStateFrom"] = json!("1.3"))),
        ("soundChanges is empty", change(|m| m["plugins"][0]["soundChanges"] = json!(""))),
        ("soundChanges is empty or over 1,000 bytes", change(|m| m["plugins"][0]["soundChanges"] = json!("x".repeat(1001)))),
        (
            "asset library is wrong or named twice",
            change(|m| {
                let a = m["plugins"][0]["assets"][0].clone();
                m["plugins"][0]["assets"].as_array_mut().unwrap().push(a);
            }),
        ),
        (
            "more than 256 asset libraries",
            change(|m| m["plugins"][0]["assets"] = json!((0..257).map(|n| json!({"id": format!("a{n}"), "version": "1"})).collect::<Vec<_>>())),
        ),
        (
            "a plugin with no build",
            change(|m| m["plugins"].as_array_mut().unwrap().push(json!({"format": "clap", "id": "other", "version": "1", "name": "Other"}))),
        ),
        ("more than 1,024 plugins", change(|m| m["plugins"] = json!(vec![Value::Null; 1025]))),
        ("it has no parts", change(|m| m["parts"] = json!([]))),
        ("more than 4,096 parts", change(|m| m["parts"] = json!(vec![Value::Null; 4097]))),
        ("a kind this Oscairn cannot read: widget", change(|m| m["parts"][5]["kind"] = json!("widget"))),
        ("a part without its kind", change(|m| m["parts"][5].as_object_mut().unwrap().remove("kind").map(drop).unwrap_or(()))),
        ("role is not required", change(|m| m["parts"][2]["role"] = json!("optional"))),
        ("role is not required", change(|m| m["parts"][0]["role"] = json!("maybe"))),
        ("`role` is missing", change(|m| m["parts"][3].as_object_mut().unwrap().remove("role").map(drop).unwrap_or(()))),
        ("listing is not a SHA-256", change(|m| m["parts"][5]["listing"]["sha256"] = json!("ABC"))),
        ("listing is not a SHA-256", change(|m| m["parts"][5]["listing"]["size"] = json!(0))),
        ("listing is not a SHA-256", change(|m| m["parts"][5]["listing"]["size"] = json!((64u64 << 20) + 1))),
        ("`size` is missing or not a whole number", change(|m| m["parts"][5]["listing"]["size"] = json!(-1))),
        ("`installed` is missing or not a whole number", change(|m| m["parts"][5]["installed"] = json!(1.5))),
        ("more than 256 GiB", change(|m| m["parts"][5]["installed"] = json!((256u64 << 30) + 1))),
        (
            "more than 256 GiB installed",
            change(|m| {
                m["parts"][2]["installed"] = json!(200u64 << 30);
                m["parts"][3]["installed"] = json!(100u64 << 30);
            }),
        ),
        ("a build part for no known platform", change(|m| m["parts"][0]["platform"] = json!("linux-riscv64"))),
        ("field the format does not have: platform", change(|m| m["parts"][2]["platform"] = json!(LINUX))),
        ("field the format does not have: id", change(|m| m["parts"][0]["id"] = json!("x"))),
        ("a build of a plugin the manifest does not list", change(|m| m["parts"][0]["builds"][0]["version"] = json!("9"))),
        ("not one .clap bundle at the part's root", change(|m| m["parts"][0]["builds"][0]["path"] = json!("Plugins/test.clap"))),
        ("not one .clap bundle at the part's root", change(|m| m["parts"][0]["builds"][0]["path"] = json!("test.so"))),
        ("not one .clap bundle at the part's root", change(|m| m["parts"][0]["builds"][0]["path"] = json!(".clap"))),
        ("a build's digest is not a SHA-256", change(|m| m["parts"][0]["builds"][0]["sha256"] = json!("00"))),
        ("estimate is out of range", change(|m| m["parts"][0]["builds"][0]["estimate"]["cpu"] = json!(65))),
        ("estimate is out of range", change(|m| m["parts"][0]["builds"][0]["estimate"]["memory"] = json!(-1))),
        ("estimate needs its cpu and memory", change(|m| m["parts"][0]["builds"][0]["estimate"] = json!({"cpu": 1}))),
        (
            "too many signatures",
            change(|m| {
                let s = m["parts"][0]["builds"][0]["signatures"][0].clone();
                m["parts"][0]["builds"][0]["signatures"] = json!(vec![s; 65]);
            }),
        ),
        ("no builds or more than 64", change(|m| m["parts"][0]["builds"] = json!([]))),
        (
            "builds at two paths",
            change(|m| {
                let mut b = m["parts"][0]["builds"][0].clone();
                b["id"] = json!("org.example.test2");
                b["path"] = json!("other.clap");
                b["signatures"] = json!([]);
                m["parts"][0]["builds"].as_array_mut().unwrap().push(b);
                m["plugins"].as_array_mut().unwrap().push(json!({"format": "clap", "id": "org.example.test2", "version": "1.2.0", "name": "Two"}));
            }),
        ),
        (
            "two linux-arm64 build parts for test.clap",
            change(|m| {
                m["parts"][1]["platform"] = json!(LINUX);
                m["parts"][1]["builds"][0]["signatures"] = json!([]);
            }),
        ),
        (
            "two linux-arm64 builds of org.example.test",
            change(|m| {
                m["parts"][1]["platform"] = json!(LINUX);
                m["parts"][1]["builds"][0]["signatures"] = json!([]);
                m["parts"][1]["builds"][0]["path"] = json!("again.clap");
            }),
        ),
        ("two parts with one listing", change(|m| m["parts"][5]["listing"] = m["parts"][4]["listing"].clone())),
        (
            "two assets parts with the ID",
            change(|m| {
                let mut p = m["parts"][2].clone();
                p["listing"]["sha256"] = json!("a".repeat(64));
                m["parts"].as_array_mut().unwrap().push(p);
            }),
        ),
        (
            "two licenses parts",
            change(|m| {
                let mut p = m["parts"][5].clone();
                p["listing"]["sha256"] = json!("b".repeat(64));
                m["parts"].as_array_mut().unwrap().push(p);
            }),
        ),
        (
            "listings take more than 64 MiB together",
            change(|m| {
                m["parts"][2]["listing"]["size"] = json!(32u64 << 20);
                m["parts"][3]["listing"]["size"] = json!(32u64 << 20);
            }),
        ),
        ("`license` is missing", change(|m| m["parts"][2].as_object_mut().unwrap().remove("license").map(drop).unwrap_or(()))),
        ("names no license", change(|m| m["parts"][2]["license"] = json!(""))),
        ("ID, version or name is wrong", change(|m| m["parts"][3]["version"] = json!("1 0"))),
        ("an item's kind, ID or path is wrong", change(|m| m["parts"][3]["items"][0]["path"] = json!("Sounds/Init/x"))),
        ("an item's kind, ID or path is wrong", change(|m| m["parts"][3]["items"][0]["id"] = json!("a/b"))),
        ("an item's name is wrong", change(|m| m["parts"][3]["items"][0]["name"] = json!("Init\nFake"))),
        ("an item's name is wrong", change(|m| m["parts"][3]["items"][0]["name"] = json!("Init\u{202E}Fake"))),
        ("an item's name is wrong", change(|m| m["parts"][3]["items"][0]["name"] = json!("Init\u{200B}Fake"))),
        ("an item's name is wrong", change(|m| m["parts"][3]["items"][0]["name"] = json!("x".repeat(129)))),
        (
            "an item twice",
            change(|m| {
                let i = m["parts"][3]["items"][0].clone();
                m["parts"][3]["items"].as_array_mut().unwrap().push(i);
            }),
        ),
        ("a package of plugin builds names no license", change(|m| m.as_object_mut().unwrap().remove("license").map(drop).unwrap_or(()))),
        ("without their source", change(|m| m.as_object_mut().unwrap().remove("source").map(drop).unwrap_or(()))),
        ("or a licenses part", change(|m| m["parts"].as_array_mut().unwrap().truncate(5))),
        (
            "without a licenses part holding its text",
            change(|m| {
                m["parts"].as_array_mut().unwrap().truncate(5);
                m["license"] = json!("LicenseRef-Mine");
                m["parts"][2]["license"] = json!("MIT");
            }),
        ),
    ];
    for (why, edit) in cases {
        let f = t.0.join(format!("case-{}", N.fetch_add(1, Ordering::Relaxed)));
        copy_tree(&base, &f);
        let mut m = original.clone();
        edit(&mut m);
        set_manifest(&f, &m);
        refused(&f, &t.0, &Selection::default(), why);
        fs::remove_dir_all(&f).unwrap();
    }
    // Text rules on the manifest's bytes.
    for (bytes, why) in [
        (b"{\"format\":\"oscairn.package\",\"format\":\"oscairn.package\"}".to_vec(), "a key twice"),
        (format!("{}1{}", "[".repeat(17), "]".repeat(17)).into_bytes(), "nesting limit"),
        (b"{} {}".to_vec(), "not valid JSON"),
        (vec![b' '; (16 << 20) + 1], "over 16 MiB"),
    ] {
        let f = t.0.join(format!("case-{}", N.fetch_add(1, Ordering::Relaxed)));
        copy_tree(&base, &f);
        set_manifest_bytes(&f, &bytes);
        refused(&f, &t.0, &Selection::default(), why);
    }
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::create_dir_all(to).unwrap();
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn every_listing_rule_refuses() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let base = folder(&t.0, &olib);
    let m = manifest(&base);
    let assets = listing(&base, &m, 2);
    let pack = assets["packs"][0].clone();
    let file = |l: &Value, path: &str| l["files"].as_array().unwrap().iter().position(|x| x["path"] == path).unwrap();
    let a = file(&assets, "Voicings/a.json");
    let big = file(&assets, "Tables/big.bin");
    let cases: Vec<(usize, &str, Change)> = vec![
        (2, "not format oscairn.part", change(|l| l["format"] = json!("oscairn.parts"))),
        (2, "not format oscairn.part", change(|l| l["version"] = json!(2))),
        (2, "field the format does not have", change(|l| l["extra"] = json!(1))),
        (2, "lists no files", change(|l| l["files"] = json!([]))),
        (2, "path is unsafe", change(move |l| l["files"][a]["path"] = json!("../a.json"))),
        (2, "path is unsafe", change(move |l| l["files"][a]["path"] = json!("Voicings/.hidden"))),
        (2, "SHA-256 malformed", change(move |l| l["files"][a]["sha256"] = json!("x"))),
        (
            2,
            "a file listed twice",
            change(move |l| {
                let f = l["files"][a].clone();
                l["files"].as_array_mut().unwrap().push(f);
            }),
        ),
        (
            2,
            "differ only in case",
            change(move |l| {
                let mut f = l["files"][a].clone();
                f["path"] = json!("Voicings/A.json");
                l["files"].as_array_mut().unwrap().push(f);
            }),
        ),
        (
            2,
            "both a file and a folder: Voicings/a.json",
            change(move |l| {
                let mut f = l["files"][a].clone();
                f["path"] = json!("Voicings/a.json/inner");
                l["files"].as_array_mut().unwrap().push(f);
            }),
        ),
        (2, "a pack the listing does not have", change(move |l| l["files"][a]["pack"] = json!(1))),
        (2, "both in a pack and in chunks", change(move |l| l["files"][a]["chunks"] = json!(["0".repeat(64)]))),
        (
            2,
            "chunks do not match its size",
            change(move |l| {
                l["files"][big].as_object_mut().unwrap().insert("chunks".into(), json!(["0".repeat(64)]));
            }),
        ),
        (2, "larger than a chunk that is not chunked", change(move |l| l["files"][big]["size"] = json!((16u64 << 20) + 1))),
        (2, "a pack no file is in", change(|l| l["packs"].as_array_mut().unwrap().push(json!({"sha256": "c".repeat(64), "size": 10})))),
        (2, "is listed twice", change(move |l| l["packs"].as_array_mut().unwrap().push(pack.clone()))),
        (2, "a size of at most 64 MiB", change(|l| l["packs"][0]["size"] = json!((64u64 << 20) + 1))),
        (2, "packed file over 64 MiB", change(move |l| l["files"][a]["size"] = json!((64u64 << 20) + 1))),
        (2, "does not take the bytes its manifest says", change(move |l| l["files"][a]["size"] = json!(8))),
        (
            0,
            "holds more than its bundle",
            change(|l| {
                let mut f = l["files"][0].clone();
                f["path"] = json!("extra.txt");
                l["files"].as_array_mut().unwrap().push(f);
            }),
        ),
        (0, "not what the manifest says", change(|l| l["files"][0]["sha256"] = json!("d".repeat(64)))),
        (3, "an item is not in its part", change(|l| l["files"][0]["path"] = json!("Sounds/Other/sound.json"))),
    ];
    for (part, why, edit) in cases {
        let f = t.0.join(format!("case-{}", N.fetch_add(1, Ordering::Relaxed)));
        copy_tree(&base, &f);
        let mut l = listing(&f, &m, part);
        edit(&mut l);
        set_listing(&f, part, &l);
        // A changed size changes the bytes installed: the manifest says what the listing does, except where that is the test.
        if why != "does not take the bytes its manifest says" {
            let mut m = manifest(&f);
            let total: u64 = l["files"].as_array().unwrap().iter().filter_map(|x| x["size"].as_u64()).sum();
            m["parts"][part]["installed"] = json!(total);
            set_manifest(&f, &m);
        }
        refused(&f, &t.0, &Selection::default(), why);
        fs::remove_dir_all(&f).unwrap();
    }
    // A listing that is not the manifest's, by size or hash.
    let f = t.0.join("wrong-listing");
    copy_tree(&base, &f);
    let mut m2 = m.clone();
    m2["parts"][2]["listing"]["size"] = json!(m["parts"][2]["listing"]["size"].as_u64().unwrap() + 1);
    set_manifest(&f, &m2);
    refused(&f, &t.0, &Selection::default(), "not what its listing says");
}

/// The listings' sizes together are refused by the manifest alone, at one byte past the limit and with none of them there.
#[test]
fn listings_too_large_together_are_refused_before_any_is_read() {
    let t = Temp::new();
    let base = folder(&t.0, &valid(&t.0, false, true));
    let mut m = manifest(&base);
    let others: u64 = m["parts"].as_array().unwrap().iter().skip(1).map(|p| p["listing"]["size"].as_u64().unwrap()).sum();
    fs::remove_dir_all(base.join("blobs")).unwrap();
    m["parts"][0]["listing"]["size"] = json!((64u64 << 20) - others);
    set_manifest(&base, &m);
    assert!(read_manifest(&Container::open(&base).unwrap()).is_ok(), "64 MiB together is the most");
    m["parts"][0]["listing"]["size"] = json!((64u64 << 20) - others + 1);
    set_manifest(&base, &m);
    refused(&base, &t.0, &everything(), "listings take more than 64 MiB together");
    let c = Container::open(&base).unwrap();
    assert!(crate::read::missing(&c, &everything()).unwrap_err().to_string().contains("64 MiB together"));
}

/// A listing of 150,000 packs is read, and what it needs listed, in time that grows with its length: comparing each pack
/// with every one before it took 15 seconds and more.
#[test]
fn many_packs_are_read_in_linear_time() {
    const PACKS: usize = 150_000;
    let t = Temp::new();
    let base = folder(&t.0, &valid(&t.0, false, true));
    let mut m = manifest(&base);
    let files: Vec<Value> = (0..PACKS).map(|n| json!({"path": format!("Licenses/{n}"), "sha256": "0".repeat(64), "size": 0, "pack": n})).collect();
    let packs: Vec<Value> = (0..PACKS).map(|n| json!({"sha256": format!("{n:064x}"), "size": 1})).collect();
    set_listing(&base, 5, &json!({"format": "oscairn.part", "version": 1, "files": files, "packs": packs}));
    m["parts"][5]["listing"] = manifest(&base)["parts"][5]["listing"].clone();
    m["parts"][5]["installed"] = json!(0);
    set_manifest(&base, &m);
    let began = std::time::Instant::now();
    let missing = crate::read::missing(&Container::open(&base).unwrap(), &Selection::default()).unwrap();
    assert_eq!(missing.len(), PACKS);
    let limit = if cfg!(windows) { 10 } else { 5 };
    assert!(began.elapsed().as_secs() < limit, "{:?}", began.elapsed());
}

/// A pack blob rewritten: `entries` are (name, bytes) in order.
fn set_pack(f: &Path, part: usize, entries: &[(&str, &[u8])], t: &Path) {
    let m = manifest(f);
    let mut l = listing(f, &m, part);
    let zip = t.join(format!("pack-{}.zip", N.fetch_add(1, Ordering::Relaxed)));
    let mut w = Writer::create(&zip).unwrap();
    for (name, bytes) in entries {
        w.add(name, bytes.len() as u64, &mut &bytes[..]).unwrap();
    }
    w.finish().unwrap();
    let (h, n) = put_blob(f, &fs::read(&zip).unwrap());
    l["packs"][0] = json!({"sha256": h, "size": n});
    set_listing(f, part, &l);
}

#[test]
fn every_blob_rule_refuses() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let base = folder(&t.0, &olib);
    let m = manifest(&base);
    let fresh = |name: &str| {
        let f = t.0.join(format!("{name}-{}", N.fetch_add(1, Ordering::Relaxed)));
        copy_tree(&base, &f);
        f
    };
    let assets = listing(&base, &m, 2);
    let big = assets["files"].as_array().unwrap().iter().find(|x| x["path"] == "Tables/big.bin").unwrap()["sha256"].as_str().unwrap().to_owned();
    // A whole blob changed, cut short, missing, or a link.
    let f = fresh("changed");
    let p = blob_path(&f, &big);
    let mut bytes = fs::read(&p).unwrap();
    bytes[5] ^= 1;
    fs::write(&p, &bytes).unwrap();
    refused(&f, &t.0, &Selection::default(), "not what its listing says");
    bytes.pop();
    fs::write(&p, &bytes).unwrap();
    refused(&f, &t.0, &Selection::default(), "not what its listing says");
    bytes.extend_from_slice(b"xy");
    fs::write(&p, &bytes).unwrap();
    refused(&f, &t.0, &Selection::default(), "larger than its listed size");
    fs::remove_file(&p).unwrap();
    refused(&f, &t.0, &Selection::default(), "a blob it does not have");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.0.join("src/assets/Tables/big.bin"), &p).unwrap();
        refused(&f, &t.0, &Selection::default(), "not a file");
    }
    // Packs holding more, less, or other than their files.
    let (a, b) = (&b"{\"a\":1}"[..], &b"{\"b\":2}"[..]);
    let f = fresh("extra");
    set_pack(&f, 2, &[("Voicings/a.json", a), ("Voicings/b.json", b), ("Voicings/c.json", b)], &t.0);
    refused(&f, &t.0, &Selection::default(), "one its listing does not put there: Voicings/c.json");
    let f = fresh("twice");
    set_pack(&f, 2, &[("Voicings/a.json", a), ("Voicings/a.json", a), ("Voicings/b.json", b)], &t.0);
    refused(&f, &t.0, &Selection::default(), "a pack holding a file twice");
    let f = fresh("short");
    set_pack(&f, 2, &[("Voicings/a.json", a)], &t.0);
    refused(&f, &t.0, &Selection::default(), "without a file its listing puts there: Voicings/b.json");
    let f = fresh("size");
    set_pack(&f, 2, &[("Voicings/a.json", a), ("Voicings/b.json", b"{\"b\":22}")], &t.0);
    refused(&f, &t.0, &Selection::default(), "not its listed size: Voicings/b.json");
    let f = fresh("content");
    set_pack(&f, 2, &[("Voicings/a.json", a), ("Voicings/b.json", b"{\"b\":3}")], &t.0);
    refused(&f, &t.0, &Selection::default(), "a packed file that is not what its listing says");
    let f = fresh("folder");
    set_pack(&f, 2, &[("Voicings/", b""), ("Voicings/a.json", a), ("Voicings/b.json", b)], &t.0);
    refused(&f, &t.0, &Selection::default(), "a folder or link in a pack");
    let f = fresh("notzip");
    let mut l = listing(&f, &m, 2);
    let (h, n) = put_blob(&f, b"not a zip at all, but long enough to have no end record...");
    l["packs"][0] = json!({"sha256": h, "size": n});
    set_listing(&f, 2, &l);
    refused(&f, &t.0, &Selection::default(), "a pack that is not a zip");
    // Zip records a pack must not use: a link, a data descriptor, encryption, an unknown method.
    for (what, at, value) in [("link", "attr", 0o120777u32 << 16), ("descriptor", "flags", 0x08), ("encrypted", "flags", 0x01), ("method", "method", 12)] {
        let f = fresh(what);
        let zip = t.0.join(format!("{what}.zip"));
        let mut w = Writer::create(&zip).unwrap();
        w.add("Voicings/a.json", a.len() as u64, &mut &a[..]).unwrap();
        w.add("Voicings/b.json", b.len() as u64, &mut &b[..]).unwrap();
        w.finish().unwrap();
        let mut bytes = fs::read(&zip).unwrap();
        let cd = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        let (offset, width) = match at {
            "attr" => (38, 4),
            "flags" => (8, 2),
            _ => (10, 2),
        };
        bytes[cd + offset..cd + offset + width].copy_from_slice(&value.to_le_bytes()[..width]);
        let mut l = listing(&f, &m, 2);
        let (h, n) = put_blob(&f, &bytes);
        l["packs"][0] = json!({"sha256": h, "size": n});
        set_listing(&f, 2, &l);
        let why = match what {
            "link" => "a folder or link in a pack",
            "method" => "an entry cannot be read",
            _ => "data descriptor",
        };
        refused(&f, &t.0, &Selection::default(), why);
    }
    // A deflated pack entry is read; one that inflates past its size is refused.
    let f = fresh("deflated");
    deflated_pack(&f, &m, &t.0, a, a.len() as u64);
    assert!(try_read(&f, &t.0, &Selection::default()).is_ok());
    let f = fresh("bomb");
    let bomb = vec![b'{'; 100_000];
    deflated_pack(&f, &m, &t.0, &bomb, a.len() as u64);
    refused(&f, &t.0, &Selection::default(), "not the size it says");
}

/// The room a package needs where it is staged, as `read`'s check has it: its bytes, each pack's scratch copy,
/// a block for every file and the 64 MiB margin (the installers' free space check, #645).
fn need_room(f: &Path) -> u64 {
    let m = manifest(f);
    let (mut installed, mut largest, mut files) = (0u64, 0u64, 0u64);
    for i in 0..m["parts"].as_array().unwrap().len() {
        let l = listing(f, &m, i);
        installed += l["files"].as_array().unwrap().iter().filter_map(|x| x["size"].as_u64()).sum::<u64>();
        largest = largest.max(l["packs"].as_array().unwrap().iter().filter_map(|p| p["size"].as_u64()).max().unwrap_or(0));
        files += l["files"].as_array().unwrap().len() as u64;
    }
    installed + largest + files * 4096 + (64 << 20)
}

#[test]
fn a_package_is_refused_before_staging_when_there_is_not_room() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let need = need_room(&folder(&t.0, &olib));
    // One byte short of what it takes, each file's block and the margin included, is refused; exactly that much is enough.
    refused(&olib, &t.0, &Selection { room: Some(need - 1), ..everything() }, "there is not room for it");
    assert!(try_read(&olib, &t.0, &Selection { room: Some(need), ..everything() }).is_ok());
    refused(&olib, &t.0, &Selection { room: Some(0), ..everything() }, "there is not room for it");
}

#[test]
fn the_free_room_is_read_from_the_file_system() {
    let t = Temp::new();
    let free = crate::space::available(&t.0).expect("the temp folder's drive is readable");
    assert!(free > 0, "the temp folder's drive reports {free} bytes free");
    assert_eq!(crate::space::available(&t.0.join("no-such-folder")), None, "a folder that is not there cannot be read");
    // What `read` checks against: the room given, else the file system's.
    assert!(crate::read::room(&t.0, &Selection::default()).is_some_and(|room| room > 0), "a selection that names no room is checked against the drive's");
    assert_eq!(crate::read::room(&t.0, &Selection { room: Some(7), ..Selection::default() }), Some(7));
}

/// Windows MAX_PATH is 260 chars. The staged path under the data folder must stay short enough
/// that a reasonable data-home prefix (up to 90 chars) plus the staging folder name plus the
/// deepest staged file fits under 260. (#837)
#[test]
fn staged_paths_fit_under_windows_max_path() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let pkg = try_read(&olib, &t.0, &everything()).unwrap();
    let mut longest = 0usize;
    for state in &pkg.parts {
        if let PartState::Read { listing, root } = state {
            let dir_name = root.file_name().unwrap().to_string_lossy();
            for f in &listing.files {
                longest = longest.max(dir_name.len() + 1 + f.path.len());
            }
        }
    }
    // .install-<pid>-<random> ≤ 27; leave 90 for the data-home prefix.
    let budget = 260 - 90 - 27 - 1;
    assert!(longest <= budget, "longest staged path is {longest} chars, budget is {budget}");
    for state in &pkg.parts {
        if let PartState::Read { root, .. } = state {
            let name = root.file_name().unwrap().to_string_lossy();
            assert!(name.len() < 20, "listing directory {name:?} is too long for Windows paths");
        }
    }
}

/// The assets part's pack rewritten with Voicings/a.json deflated, declared `declared` bytes long.
fn deflated_pack(f: &Path, m: &Value, t: &Path, content: &[u8], declared: u64) {
    let raw = miniz_oxide::deflate::compress_to_vec(content, 6);
    let mut crc = crate::zip::Crc32::new();
    crc.update(content);
    let crc = crc.value();
    let b = b"{\"b\":2}";
    let mut bc = crate::zip::Crc32::new();
    bc.update(b);
    let mut z = Vec::new();
    let mut cd = Vec::new();
    for (name, method, crc, compressed, size, data) in
        [("Voicings/a.json", 8u16, crc, raw.len() as u32, declared as u32, raw.clone()), ("Voicings/b.json", 0, bc.value(), 7, 7, b.to_vec())]
    {
        let offset = z.len() as u32;
        let header = |sig: &[u8], central: bool| {
            let mut h = sig.to_vec();
            if central {
                h.extend_from_slice(&20u16.to_le_bytes());
            }
            h.extend_from_slice(&20u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&method.to_le_bytes());
            h.extend_from_slice(&[0, 0, 0x21, 0]);
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&compressed.to_le_bytes());
            h.extend_from_slice(&size.to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            if central {
                h.extend_from_slice(&[0; 6]);
                h.extend_from_slice(&(0o100644u32 << 16).to_le_bytes());
                h.extend_from_slice(&offset.to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        z.extend(header(b"PK\x03\x04", false));
        z.extend_from_slice(&data);
        cd.extend(header(b"PK\x01\x02", true));
    }
    let cd_at = z.len() as u32;
    z.extend_from_slice(&cd);
    z.extend_from_slice(b"PK\x05\x06\0\0\0\0\x02\0\x02\0");
    z.extend_from_slice(&(cd.len() as u32).to_le_bytes());
    z.extend_from_slice(&cd_at.to_le_bytes());
    z.extend_from_slice(&[0, 0]);
    let _ = t;
    let mut l = listing(f, m, 2);
    let (h, n) = put_blob(f, &z);
    l["packs"][0] = json!({"sha256": h, "size": n});
    set_listing(f, 2, &l);
}

#[test]
fn every_container_rule_refuses() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let z = Zip::open(&olib, 1 << 20).unwrap();
    let entries: Vec<(String, Vec<u8>)> = z
        .entries
        .iter()
        .map(|e| {
            let mut b = Vec::new();
            z.read(e, |d| {
                b.extend_from_slice(d);
                Ok(())
            })
            .unwrap();
            (e.name.clone(), b)
        })
        .collect();
    type Entries = Vec<(String, Vec<u8>)>;
    let rezip = |edit: &dyn Fn(&mut Entries)| {
        let mut e = entries.clone();
        edit(&mut e);
        let out = t.0.join(format!("c-{}.olib", N.fetch_add(1, Ordering::Relaxed)));
        let mut w = Writer::create(&out).unwrap();
        for (name, bytes) in &e {
            w.add(name, bytes.len() as u64, &mut &bytes[..]).unwrap();
        }
        w.finish().unwrap();
        out
    };
    let sel = Selection::default();
    refused(&rezip(&|e| e.push(("readme.txt".into(), b"hi".to_vec()))), &t.0, &sel, "an entry that is not library.json");
    refused(&rezip(&|e| e.push(("Plugins/x.clap".into(), b"hi".to_vec()))), &t.0, &sel, "an entry that is not library.json");
    refused(&rezip(&|e| e.push(("blobs/".into(), Vec::new()))), &t.0, &sel, "a folder or link in the container");
    refused(
        &rezip(&|e| {
            let blob = e.iter().find(|x| x.0.starts_with("blobs/")).unwrap().clone();
            e.push(blob);
        }),
        &t.0,
        &sel,
        "an entry twice",
    );
    refused(
        &rezip(&|e| {
            let at = e.iter().position(|x| x.0.starts_with("blobs/")).unwrap();
            let name = e[at].0.clone();
            e[at].0 = format!("blobs/zz/{}", &name[9..]);
        }),
        &t.0,
        &sel,
        "an entry that is not library.json",
    );
    refused(&rezip(&|e| e.retain(|x| x.0 != "library.json")), &t.0, &sel, "it has no library.json");
    refused(&rezip(&|e| e.push(("library.sig".into(), b"{}".to_vec()))), &t.0, &sel, "an entry twice");
    let cut = t.0.join("cut.olib");
    let bytes = fs::read(&olib).unwrap();
    fs::write(&cut, &bytes[..100]).unwrap();
    refused(&cut, &t.0, &sel, "not a zip file");
    // The staging folder must be new.
    let c = Container::open(&olib).unwrap();
    fs::create_dir(t.0.join("taken")).unwrap();
    assert!(matches!(read(&c, &t.0.join("taken"), &sel), Err(crate::Error::Io(..))));
    // The manifest alone.
    let (m, sig) = read_manifest(&c).unwrap();
    assert_eq!(m.id, "org.example.test");
    assert!(sig.is_some());
}

/// A small deterministic generator for the fuzzing below.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn staged_files(p: &crate::Package) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for state in &p.parts {
        if let PartState::Read { listing, root } = state {
            for f in &listing.files {
                out.push((f.path.clone(), fs::read(root.join(&f.path)).unwrap()));
            }
        }
    }
    out
}

#[test]
fn changed_bytes_never_panic_and_never_change_what_is_accepted() {
    let t = Temp::new();
    fuzz(&t, &valid(&t.0, false, true), 2, &everything());
}

/// The same for a package of app parts (RFC 0022): its listing fuzzed is the first app part's.
#[test]
fn changed_app_parts_never_panic_and_never_change_what_is_accepted() {
    let t = Temp::new();
    fuzz(&t, &app_package(&t.0), 0, &Selection { platform: Some(MAC.into()), ..Selection::default() });
}

/// Changes `olib`'s bytes, and its manifest's and part `listed`'s listing's re-signed: nothing panics, and nothing
/// changed is accepted unless it stages what the original does.
fn fuzz(t: &Temp, olib: &Path, listed: usize, selection: &Selection) {
    let olib = olib.to_path_buf();
    let original = staged_files(&try_read(&olib, &t.0, selection).unwrap());
    let bytes = fs::read(&olib).unwrap();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    // The container: a few bytes changed anywhere, signed content or zip records.
    for _ in 0..400 {
        let mut b = bytes.clone();
        for _ in 0..1 + rng.below(3) {
            let at = rng.below(b.len());
            b[at] ^= 1 << rng.below(8);
        }
        let f = t.0.join("fuzz.olib");
        fs::write(&f, &b).unwrap();
        if let Ok(p) = try_read(&f, &t.0, selection) {
            assert_eq!(staged_files(&p), original, "a change was accepted and staged something else");
        }
        fs::remove_file(&f).unwrap();
    }
    // The manifest and a listing, re-signed: whatever they become, reading them never panics.
    let base = folder(&t.0, &olib);
    let manifest_bytes = fs::read(base.join("library.json")).unwrap();
    let m = manifest(&base);
    let listing_hash = m["parts"][listed]["listing"]["sha256"].as_str().unwrap().to_owned();
    let listing_bytes = fs::read(blob_path(&base, &listing_hash)).unwrap();
    for n in 0..300 {
        let f = t.0.join(format!("fz-{n}"));
        copy_tree(&base, &f);
        let mut b = if n % 2 == 0 { manifest_bytes.clone() } else { listing_bytes.clone() };
        for _ in 0..1 + rng.below(4) {
            let at = rng.below(b.len());
            match rng.below(3) {
                0 => b[at] = FUZZ[rng.below(FUZZ.len())],
                1 => {
                    b.remove(at);
                }
                _ => b.insert(at, b"{}[]\",0"[rng.below(7)]),
            }
        }
        if n % 2 == 0 {
            set_manifest_bytes(&f, &b);
        } else {
            let (h, size) = put_blob(&f, &b);
            let text = String::from_utf8_lossy(&manifest_bytes)
                .replace(&listing_hash, &h)
                .replace(&format!("\"size\":{}", listing_bytes.len()), &format!("\"size\":{size}"));
            set_manifest_bytes(&f, text.as_bytes());
        }
        let _ = try_read(&f, &t.0, selection);
        fs::remove_dir_all(&f).unwrap();
    }
}

/// An app package (RFC 0022, "Packaging"): one app's builds for two platforms, each the folder its app.json is in, each
/// signed by key() over the app's ID, version and digest, under the package's license.
fn app_package(t: &Path) -> PathBuf {
    app_package_as(t, "com.example.stepper", ("com.example.stepper", "1.2.0"))
}

/// As app_package, its parts signed as the app `id`, their app.json saying `says` (ID, appVersion).
fn app_package_as(t: &Path, id: &str, says: (&str, &str)) -> PathBuf {
    let src = t.join("src");
    let k = key();
    let mut parts = Vec::new();
    for (dir, platform) in [("mac", MAC), ("linux", LINUX)] {
        let manifest = json!({"format": "oscairn.app", "version": 1, "id": says.0, "appVersion": says.1, "name": "Stepper", "builds": {platform: "bin/stepper"}});
        put(&src, &format!("{dir}/app.json"), manifest.to_string().as_bytes());
        put(&src, &format!("{dir}/bin/stepper"), format!("the {platform} program").as_bytes());
        let mut p = part(Kind::App);
        (p.platform, p.id, p.version, p.name) = (platform.into(), id.into(), "1.2.0".into(), "Stepper".into());
        p.signatures = vec![k.sign(&app_message(&p.id, &p.version, platform, &bundle_digest(&src.join(dir)).unwrap()))];
        parts.push(p);
    }
    let m = Manifest {
        id: "com.example.stepper".into(),
        name: "Stepper".into(),
        release: "1.2.0".into(),
        license: "MIT".into(),
        source_url: String::new(),
        source_revision: String::new(),
        requires_oscairn: None,
        dependencies: Vec::new(),
        models_for: None,
        plugins: Vec::new(),
        parts,
    };
    let out = t.join("stepper.olib");
    write(&out, &m, &[src.join("mac"), src.join("linux")], Some(&k)).unwrap();
    out
}

/// An app part is the app its app.json names: one signed as one app that says it is another (or another version) is
/// refused, as is an app under Oscairn's own IDs signed by any key but the official one.
#[test]
fn an_app_is_the_one_its_part_is_signed_as() {
    let sel = Selection { platform: Some(MAC.into()), ..Selection::default() };
    for says in [("oscairn.setlist", "1.2.0"), ("com.other.app", "1.2.0"), ("com.nice.tuner", "9.9.9")] {
        let t = Temp::new();
        refused(&app_package_as(&t.0, "com.nice.tuner", says), &t.0, &sel, "does not name that ID and version");
    }
    // Signed, by a key not the official one, as one of Oscairn's own (the writer refuses to make it, so it is edited in).
    let t = Temp::new();
    let base = folder(&t.0, &app_package(&t.0));
    // A name like theirs is not theirs: it passes, and is refused only as its app.json still names the stepper.
    for (id, why) in [("oscairn.setlist", "is Oscairn's own"), ("Oscairn.Setlist", "is Oscairn's own"), ("oscairn", "is Oscairn's own"), ("org.oscairn.setlist", "is Oscairn's own"), ("ORG.Oscairn.Tuner", "is Oscairn's own"), ("com.oscairnfan.tuner", "does not name that ID"), ("org.oscairnfan.tuner", "does not name that ID")] {
        let f = t.0.join(format!("case-{}", N.fetch_add(1, Ordering::Relaxed)));
        copy_tree(&base, &f);
        let mut m = manifest(&f);
        for part in m["parts"].as_array_mut().unwrap() {
            let s = key().sign(&app_message(id, "1.2.0", part["platform"].as_str().unwrap(), part["sha256"].as_str().unwrap()));
            (part["id"], part["signatures"]) = (json!(id), json!([{"key": s.key, "signature": s.signature}]));
        }
        set_manifest(&f, &m);
        refused(&f, &t.0, &Selection::default(), why);
    }
}

/// The bytes an app's signature is over, exactly: the domain, then ID, version, platform and digest, each NUL-ended. A
/// change to any (the domain `oscairn-build-1`'s, a field left out) would let one kind of signature pass as another.
#[test]
fn an_apps_signature_is_over_exactly_these_bytes() {
    let digest = "ab".repeat(32);
    let expected = [b"oscairn-app-1\0com.example.stepper\x001.2.0\0macos-arm64\0".as_slice(), digest.as_bytes(), b"\0"].concat();
    assert_eq!(app_message("com.example.stepper", "1.2.0", MAC, &digest), expected);
    let s = Key::from_seed(&[7; 32]).sign(&expected);
    assert!(!crate::signing::verify(&s, &build_message("app", "com.example.stepper", "1.2.0", MAC, &digest)), "not a build's");
}

#[test]
fn no_builds_leaves_every_build_part_unread_and_reads_the_rest() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let p = try_read(&olib, &t.0, &Selection { no_builds: true, ..everything() }).unwrap();
    for (part, state) in p.manifest.parts.iter().zip(&p.parts) {
        assert_eq!(matches!(state, PartState::Absent), part.kind == Kind::Build, "{:?} {}", part.kind, part.id);
    }
}

#[test]
fn an_app_part_reads_with_its_digest_and_signature() {
    let t = Temp::new();
    let olib = app_package(&t.0);
    let p = try_read(&olib, &t.0, &Selection { platform: Some(MAC.into()), ..Selection::default() }).unwrap();
    let app = &p.manifest.parts[0];
    assert_eq!((app.kind, app.platform.as_str(), app.id.as_str(), app.version.as_str(), app.name.as_str()), (Kind::App, MAC, "com.example.stepper", "1.2.0", "Stepper"));
    assert_eq!(app.sha256, bundle_digest(&t.0.join("src/mac")).unwrap(), "the digest is the folder's, as a bundle's");
    assert!(crate::signing::verify(&app.signatures[0], &app_message("com.example.stepper", "1.2.0", MAC, &app.sha256)));
    let PartState::Read { root, .. } = &p.parts[0] else { panic!("read") };
    assert_eq!(fs::read(root.join("bin/stepper")).unwrap(), format!("the {MAC} program").into_bytes());
    assert!(root.join("app.json").is_file());
    // Made for one device: another platform's app part left out is not needed.
    let f = folder(&t.0, &olib);
    fs::remove_file(blob_path(&f, manifest(&f)["parts"][1]["listing"]["sha256"].as_str().unwrap())).unwrap();
    let p = try_read(&f, &t.0, &Selection { platform: Some(MAC.into()), ..Selection::default() }).unwrap();
    assert!(matches!(p.parts[1], PartState::Absent));
    // M1 (#745): skip matches full part identity (kind, ID, version, platform, listing), never listing alone.
    let listing = app.listing.clone();
    for wrong in [
        crate::SkipPart { kind: Kind::Assets, id: app.id.clone(), version: app.version.clone(), platform: app.platform.clone(), listing: listing.clone(), builds: Vec::new() },
        crate::SkipPart { kind: Kind::App, id: "com.example.other".into(), version: app.version.clone(), platform: app.platform.clone(), listing: listing.clone(), builds: Vec::new() },
        crate::SkipPart { kind: Kind::App, id: app.id.clone(), version: "2.0.0".into(), platform: app.platform.clone(), listing: listing.clone(), builds: Vec::new() },
        crate::SkipPart { kind: Kind::App, id: app.id.clone(), version: app.version.clone(), platform: LINUX.into(), listing: listing.clone(), builds: Vec::new() },
    ] {
        let p = try_read(&olib, &t.0, &Selection { platform: Some(MAC.into()), skip: vec![wrong], ..Selection::default() }).unwrap();
        assert!(matches!(p.parts[0], PartState::Read { .. }), "mismatched identity must not skip app part");
    }
    let exact = crate::SkipPart { kind: Kind::App, id: app.id.clone(), version: app.version.clone(), platform: app.platform.clone(), listing, builds: Vec::new() };
    let p = try_read(&olib, &t.0, &Selection { platform: Some(MAC.into()), skip: vec![exact], ..Selection::default() }).unwrap();
    assert!(matches!(p.parts[0], PartState::Absent), "exact identity skips held app part");
}

/// #585: a build part has no ID of its own, so a held one is told from another plugin ID's identical build (one listing
/// hash) by the plugins it holds.
#[test]
fn a_held_build_skips_only_the_plugins_it_holds() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let read = |id: &str| {
        let mac = try_read(&olib, &t.0, &Selection { platform: Some(MAC.into()), ..Selection::default() }).unwrap().manifest.parts[1].clone();
        let held = crate::SkipPart {
            kind: Kind::Build,
            id: mac.id,
            version: mac.version,
            platform: mac.platform,
            listing: mac.listing,
            builds: vec![("clap".into(), id.into(), "1.2.0".into())],
        };
        let p = try_read(&olib, &t.0, &Selection { platform: Some(MAC.into()), skip: vec![held], ..Selection::default() }).unwrap();
        matches!(p.parts[1], PartState::Read { .. })
    };
    assert!(read("org.example.twin"), "another plugin's identical build must not stand for this one");
    assert!(!read("org.example.test"), "its own held build is skipped");
}

#[test]
fn every_app_part_rule_refuses() {
    let t = Temp::new();
    let olib = app_package(&t.0);
    let base = folder(&t.0, &olib);
    let original = manifest(&base);
    let cases: Vec<(&str, Change)> = vec![
        ("an app part for no known platform: beos-m68k", change(|m| m["parts"][0]["platform"] = json!("beos-m68k"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["id"] = json!("../up"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["version"] = json!("1 2"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!(" "))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!("Gig\n\nIt asks for nothing"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!("Gig\rFake"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!("Gig\tFake"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!("Gig\0Fake"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!("Gig\u{202E}Fake"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!("Gig\u{2066}Fake\u{2069}"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!("Gig\u{200F}Fake"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["name"] = json!("Gig\u{061C}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\nFake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{202E}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{200B}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{200C}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{200D}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{2060}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{FEFF}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{00AD}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{E0041}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{FE0F}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{E0100}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{034F}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{206A}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{FFF9}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{3164}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{115F}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{FFA0}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{00A0}Fake"))),
        ("its ID, release or name is wrong", change(|m| m["name"] = json!("Pkg\u{3000}Fake"))),
        ("an app part's ID, version, name or digest is wrong", change(|m| m["parts"][0]["sha256"] = json!("abc"))),
        ("`sha256` is missing", change(|m| m["parts"][0].as_object_mut().unwrap().remove("sha256").map(drop).unwrap_or(()))),
        ("field the format does not have: builds", change(|m| m["parts"][0]["builds"] = json!([]))),
        ("role is not required", change(|m| m["parts"][0]["role"] = json!("optional"))),
        // Signed over another version, or another key's signature moved onto another digest.
        ("an app's signature does not verify", change(|m| m["parts"][0]["version"] = json!("1.2.1"))),
        // One platform's build relabeled as another's: the platform is signed.
        ("an app's signature does not verify", change(|m| m["parts"][0]["platform"] = json!("windows-x86_64"))),
        (
            "an app's signature does not verify",
            change(move |m| {
                let s = Key::from_seed(&[9; 32]).sign(&app_message("com.example.stepper", "1.2.0", MAC, &"0".repeat(64)));
                m["parts"][0]["signatures"] = json!([{"key": s.key, "signature": s.signature}]);
            }),
        ),
        // Unsigned, so the platform's signature does not refuse it first.
        ("two macos-arm64 parts of the app com.example.stepper", change(|m| {
            m["parts"][1]["platform"] = json!(MAC);
            m["parts"][1]["signatures"] = json!([]);
        })),
        ("at two versions", change(|m| {
            m["parts"][1]["version"] = json!("1.3.0");
            m["parts"][1]["signatures"] = json!([]);
        })),
        ("names no license, nor does its package", change(|m| m.as_object_mut().unwrap().remove("license").map(drop).unwrap_or(()))),
        ("come without their source", change(|m| m["license"] = json!("GPL-3.0-or-later"))),
    ];
    for (why, edit) in cases {
        let f = t.0.join(format!("case-{}", N.fetch_add(1, Ordering::Relaxed)));
        copy_tree(&base, &f);
        let mut m = original.clone();
        edit(&mut m);
        set_manifest(&f, &m);
        refused(&f, &t.0, &Selection::default(), why);
        fs::remove_dir_all(&f).unwrap();
    }
    // The listing against the part: the files changed (the digest no longer the signed one), or no app.json at its root.
    let sel = Selection { platform: Some(MAC.into()), ..Selection::default() };
    for (why, edit) in [
        ("that is not what the manifest says", Box::new(|l: &mut Value| l["files"][1]["sha256"] = json!("0".repeat(64))) as Box<dyn Fn(&mut Value)>),
        ("has no app.json at its root", Box::new(|l: &mut Value| l["files"][0]["path"] = json!("App.json"))),
    ] {
        let f = t.0.join(format!("case-{}", N.fetch_add(1, Ordering::Relaxed)));
        copy_tree(&base, &f);
        let mut l = listing(&f, &original, 0);
        edit(&mut l);
        set_listing(&f, 0, &l);
        refused(&f, &t.0, &sel, why);
    }
    // A device's own platform's app part must be there.
    let f = t.0.join("no-mac");
    copy_tree(&base, &f);
    fs::remove_file(blob_path(&f, original["parts"][0]["listing"]["sha256"].as_str().unwrap())).unwrap();
    refused(&f, &t.0, &sel, "it has no macos-arm64 part of the app com.example.stepper");
}

/// RFC 0052 (#785): `modelsFor` is a soft relation (a well-formed package ID with an optional least version),
/// library-only model packages with unknown item kinds parse cleanly, and malformed `modelsFor` or oversized
/// item lists are refused.
#[test]
fn models_for_manifest_rules_and_item_limits() {
    use crate::manifest::ModelsFor;
    let t = Temp::new();
    let src = t.0.join("src");
    put(&src, "Items/org.oscairn.organ.voicing/B3/voicing.json", br#"{"format":"org.oscairn.organ.voicing","version":1,"info":{"id":"b3-1958","name":"1958 B3","description":"","tags":[],"color":"","revision":"r1","parent":"","hash":"","origin":null}}"#);
    let mut lib = part(Kind::Library);
    (lib.id, lib.version, lib.name) = ("org.oscairn.organ.hammond".into(), "1.0.0".into(), "Hammond Models".into());
    lib.items.push(item("org.oscairn.organ.voicing", "b3-1958", "Items/org.oscairn.organ.voicing/B3"));
    let m = Manifest {
        id: "org.oscairn.organ.hammond".into(),
        name: "Hammond Models".into(),
        release: "1.0.0".into(),
        license: "CC0-1.0".into(),
        source_url: String::new(),
        source_revision: String::new(),
        requires_oscairn: None,
        dependencies: Vec::new(),
        models_for: Some(ModelsFor { id: "org.oscairn.organ".into(), version: "1.2.0".into() }),
        plugins: Vec::new(),
        parts: vec![lib],
    };
    let out = t.0.join("hammond.olib");
    let raw = write(&out, &m, &[src], None).unwrap();
    let parsed = Manifest::parse(&raw).unwrap();
    assert_eq!(parsed.models_for, Some(ModelsFor { id: "org.oscairn.organ".into(), version: "1.2.0".into() }));
    assert!(parsed.dependencies.is_empty());
    assert!(parsed.plugins.is_empty());

    // Read whole container back: stages the unknown-type item folder cleanly.
    let c = Container::open(&out).unwrap();
    let pkg = read(&c, &t.0.join("stage"), &Selection::default()).unwrap();
    assert_eq!(pkg.manifest.models_for, Some(ModelsFor { id: "org.oscairn.organ".into(), version: "1.2.0".into() }));

    // String shorthand, object without version, and null are all accepted.
    let base: Value = serde_json::from_slice(&raw).unwrap();
    for (val, expected) in [
        (json!("org.oscairn.organ"), Some(ModelsFor { id: "org.oscairn.organ".into(), version: String::new() })),
        (json!({"id": "org.oscairn.organ"}), Some(ModelsFor { id: "org.oscairn.organ".into(), version: String::new() })),
        (json!({"id": "org.oscairn.organ", "version": "2.0.0"}), Some(ModelsFor { id: "org.oscairn.organ".into(), version: "2.0.0".into() })),
        (Value::Null, None),
    ] {
        let mut edited = base.clone();
        edited["modelsFor"] = val;
        let got = Manifest::parse(edited.to_string().as_bytes()).unwrap();
        assert_eq!(got.models_for, expected);
    }

    // Hostile / invalid modelsFor values are refused.
    for (bad, needle) in [
        (json!(""), "modelsFor package ID is wrong"),
        (json!("../evil"), "modelsFor package ID is wrong"),
        (json!("org.oscairn.organ.hammond"), "or the package itself"),
        (json!({"id": "org.oscairn.organ", "version": ""}), "modelsFor version is wrong"),
        (json!({"id": "org.oscairn.organ", "version": "../1.0"}), "modelsFor version is wrong"),
        (json!({"id": "org.oscairn.organ", "extra": 1}), "field the format does not have"),
        (json!(42), "modelsFor is not a package ID"),
        (json!(["org.oscairn.organ"]), "modelsFor is not a package ID"),
    ] {
        let mut edited = base.clone();
        edited["modelsFor"] = bad;
        let err = Manifest::parse(edited.to_string().as_bytes()).unwrap_err().to_string();
        assert!(err.contains(needle), "expected {needle:?} in {err:?}");
    }

    // Exceeding MAX_ITEMS_PER_PART is refused.
    let mut too_many = base.clone();
    let count = crate::manifest::MAX_ITEMS_PER_PART + 1;
    let items: Vec<Value> = (0..count).map(|i| json!({"kind": "org.oscairn.organ.voicing", "id": format!("i{i}"), "name": "X", "path": format!("Items/org.oscairn.organ.voicing/X{i}"), "signatures": []})).collect();
    too_many["parts"][0]["items"] = Value::Array(items);
    let err = Manifest::parse(too_many.to_string().as_bytes()).unwrap_err().to_string();
    assert!(err.contains("more than 65,536 items"), "unexpected error: {err}");
}

#[test]
fn a_manifest_just_over_4_mib_is_read_and_one_over_16_mib_is_not() {
    let t = Temp::new();
    let olib = valid(&t.0, false, true);
    let raw = Container::open(&olib).unwrap().manifest().to_vec();
    let padded = |bytes: usize| {
        let mut m = raw.clone();
        let close = m.len() - m.iter().rev().position(|b| *b == b'}').unwrap() - 1;
        m.splice(close..close, std::iter::repeat_n(b' ', bytes - raw.len()));
        m
    };
    let big = padded((4 << 20) + 1);
    assert!(big.len() > 4 << 20);
    assert_eq!(Manifest::parse(&big).unwrap().id, "org.example.test");
    assert!(Manifest::parse(&padded((16 << 20) + 1)).unwrap_err().to_string().contains("over 16 MiB"));
}

// System updates (RFC 0028, #264).

const DEVICE: &str = "fantom-07";
const IMAGE: &[u8] = b"a whole system image";

fn trusted() -> Vec<String> {
    vec![key().public_key()]
}

/// An update file as anyone could make one: these manifest bytes, this library.sig, these blobs under these names.
fn forged(t: &Path, manifest: &[u8], sig: Option<&str>, blobs: &[(String, &[u8])]) -> PathBuf {
    let out = t.join(format!("forged-{}.oupdate", N.fetch_add(1, Ordering::Relaxed)));
    let mut z = Writer::create(&out).unwrap();
    z.add("library.json", manifest.len() as u64, &mut &manifest[..]).unwrap();
    if let Some(s) = sig {
        z.add("library.sig", s.len() as u64, &mut s.as_bytes()).unwrap();
    }
    for (hash, bytes) in blobs {
        z.add(&format!("blobs/{}/{hash}", &hash[..2]), bytes.len() as u64, &mut &bytes[..]).unwrap();
    }
    z.finish().unwrap();
    out
}

fn update_sig(manifest: &[u8]) -> String {
    crate::write::signature_over(&key(), &crate::signing::update_message(manifest))
}

fn update_manifest() -> Value {
    json!({"format": "oscairn.update", "version": 1, "release": "1.2.0", "device": DEVICE,
           "files": [{"name": "system", "sha256": crate::sha256(IMAGE), "size": IMAGE.len()}]})
}

fn image_blob() -> Vec<(String, &'static [u8])> {
    vec![(crate::sha256(IMAGE), IMAGE)]
}

fn open_and_check(path: &Path) -> crate::Result<Update> {
    let u = Update::open(path, DEVICE, &trusted())?;
    u.check()?;
    Ok(u)
}

fn why(r: crate::Result<Update>) -> String {
    r.err().map_or("accepted".into(), |e| e.to_string())
}

#[test]
fn an_update_is_read_back_as_written() {
    let t = Temp::new();
    put(&t.0, "system.img", IMAGE);
    put(&t.0, "boot.img", b"a boot image");
    let files: Vec<_> = [("system", "system.img"), ("boot", "boot.img"), ("recovery", "boot.img")].map(|(n, f)| (n.to_owned(), t.0.join(f))).into();
    let (a, b) = (t.0.join("a.oupdate"), t.0.join("b.oupdate"));
    let m = update::write(&a, "1.2.0", DEVICE, &files, &key()).unwrap();
    update::write(&b, "1.2.0", DEVICE, &files, &key()).unwrap();
    assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap(), "the same files give the same bytes");
    let u = open_and_check(&a).unwrap();
    assert_eq!((&u.manifest, &u.key), (&m, &key().public_key()));
    assert_eq!((u.manifest.release.as_str(), u.manifest.files.len()), ("1.2.0", 3));
    for (file, bytes) in u.manifest.files.iter().zip([IMAGE, b"a boot image", b"a boot image"]) {
        let mut got = Vec::new();
        u.read(file, |d| {
            got.extend_from_slice(d);
            Ok(())
        })
        .unwrap();
        assert_eq!(got, bytes, "{}", file.name);
    }
    assert!(update::write(&a, "1.2.0", DEVICE, &files, &key()).is_err(), "never over another file");
    let bad = t.0.join("bad.oupdate");
    assert!(update::write(&bad, "1.2.0", DEVICE, &[], &key()).is_err() && !bad.exists());
    // An update is never a package, nor a package an update.
    assert!(try_read(&a, &t.0, &everything()).is_err());
    assert!(Update::open(&valid(&t.0, false, true), DEVICE, &trusted()).is_err());
}

#[test]
fn an_update_is_refused_unless_a_trusted_key_signed_it_for_this_device() {
    let t = Temp::new();
    let m = update_manifest().to_string().into_bytes();
    let good = forged(&t.0, &m, Some(&update_sig(&m)), &image_blob());
    open_and_check(&good).unwrap();
    let refuses = |r: crate::Result<Update>, wanted: &str| {
        let got = why(r);
        assert!(got.contains(wanted), "wanted {wanted:?}, got {got:?}");
    };
    refuses(open_and_check(&forged(&t.0, &m, None, &image_blob())), "not signed");
    refuses(Update::open(&good, DEVICE, &[]), "does not trust");
    refuses(Update::open(&good, DEVICE, &[Key::from_seed(&[9; 32]).public_key()]), "does not trust");
    refuses(Update::open(&good, "fantom-06", &trusted()), "another device: fantom-07");
    // The trusted key's signature over the same bytes as a package is not one over an update.
    refuses(open_and_check(&forged(&t.0, &m, Some(&signature_json(&key(), &m)), &image_blob())), "does not verify");
    // Another manifest under a good signature, and another's signature under the trusted key's name.
    let other = String::from_utf8(m.clone()).unwrap().replace("1.2.0", "1.3.0").into_bytes();
    refuses(open_and_check(&forged(&t.0, &other, Some(&update_sig(&m)), &image_blob())), "does not verify");
    let theirs = crate::write::signature_over(&Key::from_seed(&[9; 32]), &crate::signing::update_message(&m));
    let named = theirs.replace(&Key::from_seed(&[9; 32]).public_key(), &key().public_key());
    refuses(open_and_check(&forged(&t.0, &m, Some(&named), &image_blob())), "does not verify");
    // An untrusted manifest is not read: the signature is what refuses it.
    refuses(open_and_check(&forged(&t.0, b"{{{", None, &[])), "not signed");
    // The files: exactly those listed, each what the manifest says.
    refuses(open_and_check(&forged(&t.0, &m, Some(&update_sig(&m)), &[])), "exactly the files");
    let mut extra = image_blob();
    extra.push((crate::sha256(b"x"), b"x"));
    refuses(open_and_check(&forged(&t.0, &m, Some(&update_sig(&m)), &extra)), "exactly the files");
    refuses(open_and_check(&forged(&t.0, &m, Some(&update_sig(&m)), &[(crate::sha256(IMAGE), b"short")])), "exactly the files");
    let swapped = forged(&t.0, &m, Some(&update_sig(&m)), &[(crate::sha256(IMAGE), b"A whole system image")]);
    refuses(open_and_check(&swapped), "not what its listing says");
    // One archive, not a folder of the same tree; and not a file cut short, but for the last two bytes: the
    // zip's comment length, which no reader needs, so an update without them still holds all that was signed.
    refuses(open_and_check(&folder(&t.0, &good)), "exactly the files");
    let bytes = fs::read(&good).unwrap();
    for n in 0..bytes.len() - 2 {
        fs::write(&good, &bytes[..n]).unwrap();
        assert!(open_and_check(&good).is_err(), "cut to {n} of {} bytes", bytes.len());
    }
}

#[test]
fn every_update_manifest_rule_refuses() {
    let t = Temp::new();
    let file = |name: &str, size: u64| json!({"name": name, "sha256": crate::sha256(IMAGE), "size": size});
    let cases: Vec<(&str, Value, &str)> = vec![
        ("/format", json!("oscairn.package"), "not a system update"),
        ("/version", json!(2), "version this Oscairn does not read"),
        ("/release", json!("1.0 beta"), "release is wrong"),
        ("/release", json!(1), "`release` is missing"),
        ("/device", json!(""), "not a device profile's ID"),
        ("/device", json!("a/b"), "not a device profile's ID"),
        ("/device", json!("a".repeat(257)), "not a device profile's ID"),
        ("/files", json!("system"), "`files` is missing or not a list"),
        ("/files", json!([]), "no files or more than 16"),
        ("/files", json!((0..17).map(|n| file(&format!("f{n}"), 1)).collect::<Vec<_>>()), "no files or more than 16"),
        ("/files", json!([file("system", 20), file("system", 20)]), "file twice: system"),
        ("/files", json!([file("system", (16 << 30) + 1)]), "over 16 GiB"),
        ("/files", json!([file("a", 9 << 30), file("b", 9 << 30)]), "over 16 GiB"),
        ("/files", json!([file("a", 1), file("b", u64::MAX)]), "over 16 GiB"),
        ("/files/0/name", json!("../system"), "name, SHA-256 or size is wrong"),
        ("/files/0/sha256", json!("AB"), "name, SHA-256 or size is wrong"),
        ("/files/0/size", json!(0), "name, SHA-256 or size is wrong"),
        ("/files/0/size", json!(-1), "`size` is missing"),
        ("/files/0", json!({"name": "a", "sha256": crate::sha256(IMAGE), "size": 20, "path": "/"}), "a field the format does not have: path"),
    ];
    for (at, value, wanted) in cases {
        let mut m = update_manifest();
        *m.pointer_mut(at).unwrap() = value;
        let m = m.to_string().into_bytes();
        let got = why(open_and_check(&forged(&t.0, &m, Some(&update_sig(&m)), &image_blob())));
        assert!(got.contains(wanted), "{at}: wanted {wanted:?}, got {got:?}");
    }
    let mut unknown = update_manifest();
    unknown["mustRestart"] = json!(true);
    let mut raw = vec![(unknown.to_string(), "a field the format does not have: mustRestart")];
    raw.push((update_manifest().to_string().replace("{\"device\"", "{\"version\":1,\"device\""), "a key twice"));
    raw.push((update_manifest().to_string() + &" ".repeat(update::MAX_MANIFEST), "over 64 KiB"));
    raw.push(("[".repeat(60_000), "not valid JSON"));
    for (m, wanted) in raw {
        let got = why(open_and_check(&forged(&t.0, m.as_bytes(), Some(&update_sig(m.as_bytes())), &image_blob())));
        assert!(got.contains(wanted), "wanted {wanted:?}, got {got:?}");
    }
}

#[test]
fn changed_update_bytes_never_panic_and_never_change_what_is_accepted() {
    let t = Temp::new();
    let m = update_manifest().to_string().into_bytes();
    let bytes = fs::read(forged(&t.0, &m, Some(&update_sig(&m)), &image_blob())).unwrap();
    let original = update::Manifest::parse(&m).unwrap();
    let f = t.0.join("fuzz.oupdate");
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..2000 {
        let mut b = bytes.clone();
        for _ in 0..1 + rng.below(3) {
            let at = rng.below(b.len());
            b[at] ^= 1 << rng.below(8);
        }
        fs::write(&f, &b).unwrap();
        if let Ok(u) = open_and_check(&f) {
            assert_eq!(u.manifest, original, "a changed update was accepted as something else");
        }
    }
    // The manifest, in a sound zip (whose CRC-32 catches the changes above first): refused under the original's
    // signature, and never a panic or past the limits whoever signs it.
    for n in 0..2000 {
        let mut b = m.clone();
        for _ in 0..1 + rng.below(4) {
            let at = rng.below(b.len());
            b[at] = FUZZ[rng.below(FUZZ.len())];
        }
        if n < 200 && b != m {
            assert!(open_and_check(&forged(&t.0, &b, Some(&update_sig(&m)), &image_blob())).is_err(), "a changed manifest was accepted");
        }
        if let Ok(p) = update::Manifest::parse(&b) {
            assert!(!p.files.is_empty() && p.files.iter().map(|f| f.size).sum::<u64>() <= update::MAX_SIZE);
        }
    }
}

/// #976: `requiresOscairn` and a dependency's `maxVersion` are written, read back, optional, and refused when not
/// x.y.z, upside down or carrying a field the format does not have.
#[test]
fn version_bounds_round_trip_and_hostile_ones_are_refused() {
    use crate::manifest::{Dependency, OscairnRange};
    let t = Temp::new();
    let src = t.0.join("src");
    put(&src, "Sounds/Init/sound.json", b"{}");
    let mut lib = part(Kind::Library);
    (lib.id, lib.version, lib.name) = ("org.example.bounds".into(), "1.0.0".into(), "Bounds".into());
    lib.items.push(item("sound", "init", "Sounds/Init"));
    let range = OscairnRange { min: "0.2.0".into(), max: "1.4.10".into() };
    let dep = Dependency { id: "org.example.dep".into(), version: "1.0.0".into(), max_version: "1.9.0".into(), repository: String::new() };
    let m = Manifest {
        id: "org.example.bounds".into(),
        name: "Bounds".into(),
        release: "1.0.0".into(),
        license: String::new(),
        source_url: String::new(),
        source_revision: String::new(),
        requires_oscairn: Some(range.clone()),
        dependencies: vec![dep.clone()],
        models_for: None,
        plugins: Vec::new(),
        parts: vec![lib],
    };
    let raw = write(&t.0.join("bounds.olib"), &m, &[src], None).unwrap();
    let parsed = Manifest::parse(&raw).unwrap();
    assert_eq!(parsed.requires_oscairn, Some(range));
    assert_eq!(parsed.dependencies, vec![dep]);
    let text = String::from_utf8(raw.clone()).unwrap();
    assert!(text.contains(r#""requiresOscairn":{"min":"0.2.0","max":"1.4.10"}"#) && text.contains(r#""maxVersion":"1.9.0""#), "{text}");

    let base: Value = serde_json::from_slice(&raw).unwrap();
    let edited = |f: &dyn Fn(&mut Value)| {
        let mut v = base.clone();
        f(&mut v);
        Manifest::parse(v.to_string().as_bytes())
    };
    // Backward compatible: neither field, or a dependency with a version that is not x.y.z and no max.
    let old = edited(&|v| {
        v.as_object_mut().unwrap().remove("requiresOscairn");
        v["dependencies"]["packages"][0] = json!({"id": "org.example.dep", "version": "2-beta"});
    })
    .unwrap();
    assert_eq!(old.requires_oscairn, None);
    assert_eq!(old.dependencies[0].max_version, "");
    let open = edited(&|v| v["requiresOscairn"] = json!({"min": "1.0.0"})).unwrap();
    assert_eq!(open.requires_oscairn, Some(OscairnRange { min: "1.0.0".into(), max: String::new() }));
    let same = edited(&|v| v["requiresOscairn"] = json!({"min": "1.0.0", "max": "1.0.0"})).unwrap();
    assert!(same.requires_oscairn.is_some());

    for (bad, needle) in [
        (json!({"min": "2.0.0", "max": "1.9.9"}), "max is older than its min"),
        (json!({"min": "1.0.10", "max": "1.0.9"}), "max is older than its min"),
        (json!({"max": "1.0.0"}), "min"),
        (json!({"min": "1.0"}), "are versions x.y.z"),
        (json!({"min": "1.0.0.0"}), "are versions x.y.z"),
        (json!({"min": "01.0.0"}), "are versions x.y.z"),
        (json!({"min": "1.0.0-beta"}), "are versions x.y.z"),
        (json!({"min": "1.0.0", "max": ""}), "are versions x.y.z"),
        (json!({"min": "1.0.0\u{0}"}), "are versions x.y.z"),
        (json!({"min": "1.0.\u{202e}0"}), "are versions x.y.z"),
        (json!({"min": "1234567890.0.0"}), "are versions x.y.z"),
        (json!({"min": "1.0.0", "other": 1}), "field the format does not have"),
        (json!("1.0.0"), ""),
        (json!({"min": 1}), ""),
    ] {
        let err = edited(&|v| v["requiresOscairn"] = bad.clone()).unwrap_err().to_string();
        assert!(err.contains(needle), "{bad}: expected {needle:?} in {err:?}");
    }
    for (bad, needle) in [
        (json!({"id": "org.example.dep", "version": "2.0.0", "maxVersion": "1.0.0"}), "the least first"),
        (json!({"id": "org.example.dep", "version": "1.0", "maxVersion": "2.0.0"}), "not x.y.z"),
        (json!({"id": "org.example.dep", "version": "1.0.0", "maxVersion": "2.0.x"}), "not x.y.z"),
        (json!({"id": "org.example.dep", "version": "1.0.0", "maxVersion": ""}), "not x.y.z"),
        (json!({"id": "org.example.dep", "version": "1.0.0", "maxVersion": 2}), ""),
        (json!({"id": "org.example.dep", "version": "1.0.0", "minVersion": "1.0.0"}), "field the format does not have"),
    ] {
        let err = edited(&|v| v["dependencies"]["packages"][0] = bad.clone()).unwrap_err().to_string();
        assert!(err.contains(needle), "{bad}: expected {needle:?} in {err:?}");
    }
}

/// #976: the range's refusal names which end the running Oscairn is past.
#[test]
fn an_oscairn_range_refuses_a_host_outside_it() {
    let r = crate::manifest::OscairnRange { min: "0.3.0".into(), max: "0.9.0".into() };
    assert_eq!(r.refusal("0.2.9").as_deref(), Some("it requires Oscairn 0.3.0 or newer; update Oscairn first"));
    assert_eq!(r.refusal("0.10.0").as_deref(), Some("it was made for Oscairn up to 0.9.0; this Oscairn is 0.10.0"));
    assert_eq!(r.refusal("0.3.0"), None);
    assert_eq!(r.refusal("0.9.0"), None);
    let open = crate::manifest::OscairnRange { min: "0.3.0".into(), max: String::new() };
    assert_eq!(open.refusal("99.0.0"), None);
    // Pre-release and build suffixes on the running host compare on the x.y.z core.
    let alpha = crate::manifest::OscairnRange { min: "0.1.0".into(), max: "0.1.0".into() };
    assert_eq!(alpha.refusal("0.1.0-alpha.1"), None);
    assert_eq!(alpha.refusal("0.1.0+build.42"), None);
    assert!(alpha.refusal("0.0.9-alpha.1").is_some());
    assert!(alpha.refusal("0.1.1-alpha.1").is_some());
    let patch = crate::manifest::OscairnRange { min: "0.1.1".into(), max: "0.1.2".into() };
    assert_eq!(patch.refusal("0.1.2-alpha.1"), None);
    assert!(patch.refusal("0.1.3-alpha.1").is_some());
}
