// SPDX-License-Identifier: AGPL-3.0-or-later
//! Performances and Sounds leaving a device as .olib files and arriving on others, ported from
//! core/control/tests/archives.cpp (control-archives) with a real plugin: installed as the user's own and as a locked
//! library, chosen items, another device's archive, the plugin store, signatures and claims, library updates, asset
//! libraries, two libraries sharing an ID, samples and waveforms as content, and what does not fit a device's budget. Not here: version 3 archives, which the Rust does not install, built-in
//! keys stood in for (no setter), and oscairn-sign's own checks; those stay with the C++ test. Exports of models (RFC 0052) are in library_export.rs.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oscairn_control::files::library::{LibraryItem, LibraryQuery};
use oscairn_control::files::setlist::{Page, Setlist, Slot};
use oscairn_control::json::quote;
use oscairn_control::session::{Budget, ChainPlace, ExportSigning, InstallError, Installed, InstalledPlugin, PartInput, TrustedKey};
use oscairn_control::{JsonRpc, Session};
use oscairn_package::manifest::Kind;
use oscairn_package::rules::{platform, plugin_folder_name};
use oscairn_package::signing::{build_message, key_id, signature_file, Key};
use oscairn_package::write::{bundle_digest, write};
use oscairn_package::{sha256, Container, Manifest};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
include!("common/open_folder.rs");

const SYNTH: &str = "org.kick.test.synth";
const SAMPLE_TYPES: &str = "org.oscairn.sample-types";
include!("common/sample_files.rs");

/// The data folder is the process's: one test at a time.
static HOME: Mutex<()> = Mutex::new(());

/// A temporary folder holding every device's data folder, and the fixture plugin; none without the fixture.
struct Bench {
    root: PathBuf,
    fixture: PathBuf,
    _one: MutexGuard<'static, ()>,
}
impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn bench(name: &str) -> Option<Bench> {
    let Some(fixture) = std::env::var_os("OSCAIRN_TEST_MEMORY").filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_MEMORY not set: skipped");
        return None;
    };
    let one = HOME.lock().unwrap_or_else(PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!("oscairn-archives-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    Some(Bench { root: root.canonicalize().unwrap(), fixture: fixture.into(), _one: one })
}

impl Bench {
    fn at(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn file(&self, name: &str) -> String {
        self.at(name).to_str().unwrap().to_owned()
    }
    /// A Session of the device whose data folder is `name`.
    fn device(&self, name: &str) -> Session {
        fs::create_dir_all(self.at(name)).unwrap();
        std::env::set_var("OSCAIRN_DATA_HOME", self.at(name));
        Session::new(48000.0, 64).unwrap()
    }
    /// A copy of the fixture at `to`, with `more` at its end.
    fn build(&self, to: &str, more: &str) -> PathBuf {
        let bytes = [fs::read(&self.fixture).unwrap(), more.into()].concat();
        put(&self.at(to), bytes);
        self.at(to)
    }
    /// Device "a": a part saved as a Sound that uses a sample, saved as the Performance Set, and exported as Set.olib with
    /// this device's build of the synth and another platform's. The Sound's and the Performance's IDs, the sample's path.
    fn packed(&self) -> (String, String, String) {
        let mut a = self.device("a");
        let part = synth_part(&mut a, "Bass", &self.fixture);
        let sound = a.save_part_as_sound(part, "Bass", false).unwrap().id;
        put(&self.at("bass.wav"), wav(1));
        let sample = a.import_asset(&self.file("bass.wav")).unwrap();
        use_asset(&mut a, &[(&sample.library, &sample.path, &sample.sha256)]);
        let performance = a.save_performance_to_library("Set", false).unwrap();
        let version = self.version(&mut a);
        let build = self.build("other/Synth.clap", "\n"); // a package holds one copy of identical files
        a.add_plugin_build("clap", SYNTH, &version, &other(), build.to_str().unwrap()).unwrap();
        assert_eq!(a.export_performance(&self.file("Set.olib"), false, &ExportSigning::default()).unwrap(), Vec::<String>::new(), "nothing left out");
        (sound, performance, sample.path)
    }
    /// The fixture's version, as an export of it says.
    fn version(&self, s: &mut Session) -> String {
        let probe = self.file("version-probe.olib");
        let _ = fs::remove_file(&probe);
        s.export_performance(&probe, false, &ExportSigning::default()).unwrap();
        manifest(Path::new(&probe)).plugins[0].version.clone()
    }
}

/// A platform that is not this device's.
fn other() -> String {
    if platform() == "linux-arm64" { "macos-arm64" } else { "linux-arm64" }.into()
}

fn put(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// 480 samples of 16-bit mono sound at 48 kHz, each `level`.
fn wav(level: u16) -> Vec<u8> {
    let u32s = |v: u32| v.to_le_bytes();
    let head = [&b"RIFF"[..], &u32s(36 + 960), b"WAVEfmt ", &u32s(16), &[1, 0, 1, 0], &u32s(48000), &u32s(96000), &[2, 0, 16, 0], b"data", &u32s(960)].concat();
    [head, level.to_le_bytes().repeat(480)].concat()
}

fn synth_part(s: &mut Session, name: &str, build: &Path) -> u32 {
    let node = s.add("synth", build.to_str().unwrap(), SYNTH).unwrap();
    let part = s.add_part(name, PartInput::default(), None).unwrap();
    s.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    part
}

/// The library's items of a kind.
fn items(s: &mut Session, kind: &str) -> Vec<LibraryItem> {
    let all = s.library_query(&LibraryQuery { kind: kind.into(), ..LibraryQuery::default() }).unwrap();
    all.items.into_iter().map(|i| i.item).collect()
}

/// The fixture uses no samples: the library's one Sound is given these files, as a sampler's Sound lists them.
fn use_asset(s: &mut Session, files: &[(&str, &str, &str)]) {
    let document = Path::new(&items(s, "sound")[0].path).join("sound.json");
    let text = fs::read_to_string(&document).unwrap();
    assert!(text.contains(r#""assets":[]"#), "the Sound's plugin lists its samples");
    let list: Vec<_> = files.iter().map(|(l, p, h)| format!(r#"{{"library":{},"path":{},"sha256":"{h}"}}"#, quote(l), quote(p))).collect();
    fs::write(document, text.replacen(r#""assets":[]"#, &format!(r#""assets":[{}]"#, list.join(",")), 1)).unwrap();
    s.library_rescan().unwrap();
}

fn install(s: &mut Session, file: &str, as_library: bool, yes: bool) -> Installed {
    s.install_archive(file, as_library, &[], yes, None).unwrap()
}

/// Why an install without a yes is refused.
fn refusal(s: &mut Session, file: &str, as_library: bool) -> String {
    match s.install_archive(file, as_library, &[], false, None).unwrap_err() {
        InstallError::CodeRefused(r) => r.message,
        InstallError::Invalid(why) | InstallError::Failed(why) => why,
    }
}

fn manifest(file: &Path) -> Manifest {
    Manifest::parse(Container::open(file).unwrap().manifest()).unwrap()
}

/// Each build in an archive: platform, digest.
fn builds(file: &Path) -> Vec<(String, String)> {
    manifest(file).parts.iter().flat_map(|p| p.builds.iter().map(|b| (p.platform.clone(), b.sha256.clone()))).collect()
}

/// `from` unpacked as a package folder, without the blobs `leave` takes.
fn as_folder(from: &Path, to: &Path, leave: &dyn Fn(&str) -> bool) {
    let c = Container::open(from).unwrap();
    put(&to.join("library.json"), c.manifest());
    if let Some(signature) = c.signature() {
        put(&to.join("library.sig"), signature);
    }
    for (hash, size) in c.zip_blobs().into_iter().filter(|b| !leave(&b.0)) {
        put(&to.join("blobs").join(&hash[..2]).join(&hash), c.blob_bytes(&hash, size).unwrap());
    }
}

/// The blobs of an archive's build part for a platform: its listing and what that names.
fn build_blobs(file: &Path, platform: &str) -> Vec<String> {
    let c = Container::open(file).unwrap();
    let m = manifest(file);
    let part = m.parts.iter().find(|p| p.kind == Kind::Build && p.platform == platform).unwrap();
    let listing = String::from_utf8(c.blob_bytes(&part.listing, part.listing_size).unwrap()).unwrap();
    let mut out: Vec<_> = c.zip_blobs().into_iter().map(|b| b.0).filter(|h| listing.contains(h.as_str())).collect();
    out.push(part.listing.clone());
    out
}

#[test]
fn an_export_installs_as_the_users_own() {
    let Some(t) = bench("own") else { return };
    let (sound, performance, sample) = t.packed();
    let archive = t.file("Set.olib");
    let mut found = builds(&t.at("Set.olib"));
    found.sort();
    let mut expected = vec![(platform(), bundle_digest(&t.fixture).unwrap()), (other(), bundle_digest(&t.at("other/Synth.clap")).unwrap())];
    expected.sort();
    assert_eq!(found, expected, "the plugin goes with it, this device's build and the other platform's");

    let mut a = t.device("a");
    assert!(a.export_library_item(&performance, &archive, false, &ExportSigning::default()).is_err(), "an export never overwrites a file");
    a.export_library_item(&performance, &t.file("Saved.olib"), false, &ExportSigning::default()).unwrap();
    let saved = a.archive_contents(&t.file("Saved.olib")).unwrap();
    assert_eq!((saved.kind.as_str(), saved.id.as_str()), ("performance", performance.as_str()));
    assert_eq!(saved.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), [performance.as_str(), &sound], "with its part's Sound");

    // Its plugin builds are unsigned (RFC 0006): listed first, refused without a yes, leaving nothing.
    let mut b = t.device("b");
    let contents = b.archive_contents(&archive).unwrap();
    assert!(contents.code.len() == 2 && contents.code.iter().all(|c| c.status == "unsigned" && c.kind == "plugin") && contents.signer.status == "unsigned");
    let why = refusal(&mut b, &archive, false);
    assert!(why.contains("unknown source") && why.contains(&format!("({}) unsigned", platform())), "it lists the build: {why}");
    assert!(items(&mut b, "sound").is_empty() && !t.at("b/Plugins").exists(), "a refused install leaves nothing");
    let first = install(&mut b, &archive, false, true);
    assert_eq!((first.added, first.skipped, first.notes.len(), first.code.len()), (2, 0, 0, 2));

    let (sounds, performances) = (items(&mut b, "sound"), items(&mut b, "performance"));
    assert_eq!((sounds.len(), performances.len()), (1, 1));
    assert!(sounds[0].id != sound && performances[0].id != performance && sounds[0].library.is_empty(), "under new IDs, as the user's own");
    assert_eq!((&sounds[0].origin.item, &sounds[0].origin.hash), (&sound, &sounds[0].hash), "it records where it came from, and its hash as imported");
    let document = fs::read_to_string(Path::new(&performances[0].path).join("performance.json")).unwrap();
    let name = t.fixture.file_name().unwrap().to_str().unwrap();
    assert!(document.contains(&format!(r#""pathHint":"{name}""#)) && !document.contains(t.fixture.to_str().unwrap()), "a build's name, not where it was");

    // The store lists the plugin with both platforms' builds and what uses it; both go again with a re-export.
    let listed = b.installed_plugins().unwrap();
    assert!(listed.len() == 1 && listed[0].id == SYNTH && listed[0].platforms.len() == 2 && listed[0].used_by.len() == 2 && !listed[0].open, "{listed:?}");
    assert!(b.export_library_item(&sounds[0].id, &t.file("Again.olib"), false, &ExportSigning::default()).unwrap().is_empty());
    assert_eq!(builds(&t.at("Again.olib")).len(), 2, "a re-export carries every platform's build");

    b.load_performance_from_library(&performances[0].id, false).unwrap();
    assert!(b.parts().len() == 1 && b.parts()[0].from.sound == sounds[0].id, "the Performance's part points at the Sound's copy");
    assert!(t.at("b/assets/user").join(&sample).is_file(), "the sample came with it");

    let again = install(&mut b, &archive, false, false);
    assert_eq!((again.added, again.skipped, items(&mut b, "sound").len()), (0, 2, 1), "installing again adds nothing, and asks nothing");
    b.delete_library_item(&sounds[0].id).unwrap();
    let back = install(&mut b, &archive, false, false);
    assert_eq!((back.added, back.skipped), (1, 1), "a deleted copy comes again, the unchanged one is skipped");
}

#[test]
fn an_export_installs_as_a_locked_library() {
    let Some(t) = bench("locked") else { return };
    let (sound, performance, sample) = t.packed();
    let archive = t.file("Set.olib");
    let mut b = t.device("b");
    install(&mut b, &archive, false, true);
    assert_eq!(install(&mut b, &archive, true, false).added, 2);
    // A manifest past the old 4 MiB limit still reads (a converted library's does): padded with JSON whitespace.
    let folder = fs::read_dir(t.at("b/Libraries")).unwrap().next().unwrap().unwrap().path();
    let text = fs::read_to_string(folder.join("library.json")).unwrap();
    let end = text.rfind('}').unwrap();
    fs::write(folder.join("library.json"), format!("{}{}{}", &text[..end], " ".repeat((4 << 20) + 1), &text[end..])).unwrap();
    b.library_rescan().unwrap();
    let libraries = b.libraries().unwrap();
    assert!(libraries.len() == 1 && libraries[0].items == 2, "{libraries:?}");
    let library = libraries[0].id.clone();
    assert!(items(&mut b, "sound").iter().any(|i| i.id == sound && i.library == library), "its items keep their IDs, locked");
    assert_eq!(b.library_query(&LibraryQuery { source: library.clone(), ..LibraryQuery::default() }).unwrap().total, 2);

    b.load_performance_from_library(&performance, false).unwrap();
    assert_ne!(b.save_performance_to_library("", false).unwrap(), performance, "saving a locked Performance makes a new one");
    let part = b.parts()[0].id;
    assert_ne!(b.save_part_as_sound(part, "", false).unwrap().id, sound, "and saving a part from a locked Sound a new Sound");
    b.delete_library_item(&sound).unwrap();
    let restored = install(&mut b, &archive, true, false);
    assert_eq!((restored.added, restored.skipped), (1, 1), "installing again restores only what was deleted");

    let edit = oscairn_control::session::PerformanceInfo { name: "Mine".into(), tags: vec!["bass".into()], ..Default::default() };
    assert!(b.library_edit(&sound, &edit).is_err(), "a locked item's info is not edited");
    let own = b.library_copy(&sound).unwrap();
    let copy = |b: &mut Session| items(b, "sound").into_iter().find(|i| i.id == own).unwrap();
    let copied = copy(&mut b);
    assert!(copied.library.is_empty() && copied.name == "Bass", "the user's own, under its name");
    assert_eq!((&copied.origin.library, &copied.origin.item, &copied.origin.hash), (&library, &sound, &copied.hash), "it records where it came from");
    b.library_edit(&own, &edit).unwrap();
    assert_eq!(copy(&mut b).name, "Mine");
    b.delete_library_item(&own).unwrap();
    b.uninstall_library(&library).unwrap();
    assert!(b.libraries().unwrap().is_empty());
    assert_eq!((items(&mut b, "performance").len(), items(&mut b, "sound").len()), (2, 2), "its items go, the user's stay");
    assert!(t.at("b/assets/user").join(&sample).is_file(), "and so does the sample");
}

#[test]
fn chosen_items_only() {
    let Some(t) = bench("chosen") else { return };
    let (sound, _, _) = t.packed();
    t.device("a").export_library_item(&sound, &t.file("Bass.olib"), false, &ExportSigning::default()).unwrap();
    let mut c = t.device("c");
    assert!(c.install_archive(&t.file("Set.olib"), false, &["nothing".into()], true, None).is_err(), "an item the archive does not have is refused");
    let one = c.install_archive(&t.file("Set.olib"), false, &[sound], true, None).unwrap();
    assert_eq!((one.added, items(&mut c, "performance").len(), items(&mut c, "sound").len()), (1, 0, 1));
    let alone = install(&mut c, &t.file("Bass.olib"), false, false);
    assert_eq!((alone.added, alone.skipped, items(&mut c, "sound").len()), (0, 1, 1), "the same Sound from another archive is not added twice");
}

#[test]
fn an_archive_made_for_another_device() {
    let Some(t) = bench("elsewhere") else { return };
    t.packed();
    let archive = t.at("Set.olib");
    // This platform's build part left out, as a repository exports a package for another device: refused (RFC 0050).
    let mine = build_blobs(&archive, &platform());
    as_folder(&archive, &t.at("Elsewhere.olib"), &|h| mine.iter().any(|m| m == h));
    let mut c = t.device("c");
    let why = refusal(&mut c, &t.file("Elsewhere.olib"), false);
    assert!(why.contains(&format!("no {} build", platform())) && why.contains("another device"), "{why}");
    // The other platform's left out: its items install, with this device's build alone.
    let theirs = build_blobs(&archive, &other());
    as_folder(&archive, &t.at("Here.olib"), &|h| theirs.iter().any(|m| m == h));
    assert_eq!(install(&mut c, &t.file("Here.olib"), false, true).added, 2);
    assert_eq!(c.installed_plugins().unwrap()[0].platforms, [platform()]);
}

#[test]
#[cfg(unix)] // symlinks, which Windows gives only to administrators
fn what_an_install_cut_short_left_is_cleared() {
    let Some(t) = bench("stale") else { return };
    let home = t.at("o");
    let mut child = std::process::Command::new("true").spawn().unwrap();
    child.wait().unwrap();
    let (gone, alive) = (child.id(), std::process::id());
    let stale = [".install-1".to_owned(), ".export-1".into(), format!(".install-{gone}-7"), format!(".export-{gone}-7")];
    let kept = [".install-2".to_owned(), ".other-1".into(), format!(".install-{alive}-7")];
    for name in stale.iter().chain(&kept) {
        put(&home.join(name).join("Sounds/big.bin"), "x");
    }
    for name in [".install-1", ".export-1", ".other-1"] {
        fs::File::open(home.join(name)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(25 * 3600)).unwrap();
    }
    put(&t.at("outside/keep.bin"), "x");
    let link = home.join(format!(".install-{gone}-8"));
    std::os::unix::fs::symlink(t.at("outside"), &link).unwrap();
    let mut o = t.device("o");
    assert!(items(&mut o, "sound").is_empty());
    assert!(stale.iter().all(|n| !home.join(n).exists()), "one whose process is gone, or over a day old in the older form, goes");
    assert!(kept.iter().all(|n| home.join(n).is_dir()), "a newer one, a running process's and any other hidden folder stay");
    assert!(link.is_symlink() && t.at("outside/keep.bin").exists(), "a link of that name is not followed");
    fs::create_dir_all(home.join(&stale[2])).unwrap();
    assert!(o.install_archive(&t.file("missing.olib"), false, &[], false, None).is_err());
    assert!(!home.join(&stale[2]).exists(), "and before an install");
}

#[test]
fn the_index_is_used_while_a_file_is_unchanged() {
    let Some(t) = bench("index") else { return };
    let mut e = t.device("e");
    e.save_performance_to_library("Indexed", false).unwrap();
    e.library_rescan().unwrap();
    drop(e);
    let index = rusqlite::Connection::open(t.at("e/library/index.sqlite")).unwrap();
    assert_eq!(index.execute("UPDATE items SET name='From the index' WHERE name='Indexed'", []).unwrap(), 1);
    drop(index);
    assert_eq!(items(&mut t.device("e"), "performance")[0].name, "From the index");
}

#[test]
#[cfg(unix)] // a loaded plugin's file moved over, which Windows refuses
fn a_plugin_rebuilt_in_place_is_exported_as_rebuilt() {
    let Some(t) = bench("rebuilt") else { return };
    let build = t.build("f/Synth.clap", "");
    let mut f = t.device("f");
    f.add("synth", build.to_str().unwrap(), SYNTH).unwrap();
    f.commit().unwrap();
    assert!(f.export_performance(&t.file("Before.olib"), false, &ExportSigning::default()).unwrap().is_empty());
    assert_eq!(builds(&t.at("Before.olib"))[0].1, bundle_digest(&build).unwrap());
    // Rebuilt as a linker does: written beside it and moved over it.
    let next = t.build("f/Synth.clap.new", "rebuilt");
    fs::rename(next, &build).unwrap();
    fs::File::open(&build).unwrap().set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
    assert!(f.export_performance(&t.file("After.olib"), false, &ExportSigning::default()).unwrap().is_empty());
    assert_eq!(builds(&t.at("After.olib"))[0].1, bundle_digest(&build).unwrap());
    assert_ne!(builds(&t.at("After.olib")), builds(&t.at("Before.olib")));
}

#[test]
#[cfg(unix)] // symlinks, which Windows gives only to administrators
fn a_store_reached_through_a_link_says_the_open_performance_plays_its_build() {
    let Some(t) = bench("link") else { return };
    t.packed();
    let archive = t.file("Set.olib");
    fs::create_dir_all(t.at("real-l")).unwrap();
    std::os::unix::fs::symlink(t.at("real-l"), t.at("l")).unwrap();
    let mut l = t.device("l");
    install(&mut l, &archive, false, true);
    let performance = items(&mut l, "performance")[0].id.clone();
    l.load_performance_from_library(&performance, false).unwrap();
    let p = l.installed_plugins().unwrap().remove(0);
    assert!(l.session_status().failures.is_empty() && p.open, "the open Performance plays its build");
    assert!(l.remove_plugin(&p.format, &p.id, &p.version, "").is_err() && !l.installed_plugins().unwrap().is_empty(), "and it is not removed");
    let node = l.parts()[0].chain[0];
    l.remove(node, false).unwrap();
    l.commit().unwrap();
    let held = l.installed_plugins().unwrap().remove(0).kept_by;
    assert!(held.iter().any(|k| k.kind == "undo"), "once removed from the Performance, the undo history holds it: {held:?}");
}

#[test]
fn a_performance_plays_the_stores_build() {
    let Some(t) = bench("store") else { return };
    t.packed();
    let archive = t.file("Set.olib");
    let mut d = t.device("d");
    install(&mut d, &archive, false, true);
    let performance = items(&mut d, "performance")[0].id.clone();
    d.load_performance_from_library(&performance, false).unwrap();
    assert!(d.session_status().failures.is_empty(), "the plugin opens from the store: {:?}", d.session_status().failures);
    assert!(install(&mut d, &archive, false, false).notes.is_empty(), "the same build is not installed twice");
    let p = d.installed_plugins().unwrap().remove(0);
    assert!(p.open, "the store says the open Performance plays it");
    assert!(d.remove_plugin(&p.format, &p.id, &p.version, "").is_err() && !d.installed_plugins().unwrap().is_empty(), "so it is not removed");
    d.remove_plugin(&p.format, &p.id, &p.version, &other()).unwrap();
    assert_eq!(d.installed_plugins().unwrap()[0].platforms, [platform()], "one platform's build removed alone");
    fs::create_dir_all(t.at("d/Victim")).unwrap();
    assert!(d.remove_plugin(&p.format, &p.id, &p.version, &format!("{}/../../../../Victim", platform())).is_err());
    assert!(t.at("d/Victim").is_dir(), "a platform that climbs out of the store is refused, removing nothing");

    let node = d.parts()[0].chain[0];
    d.remove(node, false).unwrap();
    d.commit().unwrap();
    d.remove_plugin(&p.format, &p.id, &p.version, "").unwrap();
    assert!(d.installed_plugins().unwrap().is_empty(), "removed once nothing open plays it");
    let cut = t.at("d/Plugins/clap/.synth@1.removing");
    fs::create_dir_all(cut.join("bundle")).unwrap();
    assert!(d.installed_plugins().unwrap().is_empty() && !cut.exists(), "a removal cut short is cleared away");
    d.load_performance_from_library(&performance, false).unwrap();
    assert_eq!(d.session_status().failures.len(), 1, "what used it opens with a stand-in");
    install(&mut d, &archive, false, true);
    d.load_performance_from_library(&performance, false).unwrap();
    assert!(d.session_status().failures.is_empty(), "and plays again once it is installed again");
}

#[test]
fn a_broken_build_in_the_store_can_be_removed() {
    let Some(t) = bench("broken") else { return };
    t.packed();
    let mut g = t.device("g");
    install(&mut g, &t.file("Set.olib"), false, true);
    let folder = fs::read_dir(t.at("g/Plugins/clap")).unwrap().next().unwrap().unwrap().path().join(platform());
    fs::write(folder.join(t.fixture.file_name().unwrap()), "not a plugin").unwrap();
    let performance = items(&mut g, "performance")[0].id.clone();
    g.load_performance_from_library(&performance, false).unwrap();
    let p = g.installed_plugins().unwrap().remove(0);
    assert!(g.session_status().failures.len() == 1 && !p.open, "a stand-in for it does not play it");
    g.remove_plugin(&p.format, &p.id, &p.version, "").unwrap();
    assert!(g.installed_plugins().unwrap().is_empty());
}

/// Signs a build beside it, as oscairn-sign does, for each plugin of its bundle.
fn sign(build: &Path, key: &Key, platform: &str, plugins: &[(&str, &str)]) {
    let digest = bundle_digest(build).unwrap();
    let signed = plugins.iter().map(|(id, version)| key.sign(&build_message("clap", id, version, platform, &digest)));
    let list: Vec<_> = signed.map(|s| format!(r#"{{"key":"{}","signature":"{}"}}"#, s.key, s.signature)).collect();
    fs::write(format!("{}.sig", build.display()), format!("[{}]", list.join(","))).unwrap();
}

fn signers(build: &Path) -> Vec<String> {
    let text = fs::read(format!("{}.sig", build.display())).unwrap();
    signature_file(&text).unwrap().into_iter().map(|s| s.key).collect()
}

fn trusted(key: &Key, revoked: bool) -> TrustedKey {
    TrustedKey { id: String::new(), key: key.public_key(), name: "Author".into(), scope: vec!["plugins".into()], revoked }
}

/// A part's listing, which the writer fills in.
fn listing(n: usize) -> String {
    format!(r#""role":"required","listing":{{"sha256":"{n:064}","size":1}},"installed":1"#)
}

/// A package of format 4 at `file`: `fields` after its ID and name (each with a comma before it), each part's folder and fields.
fn package(file: &Path, id: &str, fields: &str, plugins: &str, parts: &[(&Path, String)], key: Option<&Key>) {
    let list: Vec<_> = parts.iter().enumerate().map(|(n, p)| format!("{{{},{}}}", listing(n + 1), p.1)).collect();
    let text = format!(r#"{{"format":"oscairn.package","version":4,"id":"{id}","name":"{id}"{fields},"plugins":[{plugins}],"parts":[{}]}}"#, list.join(","));
    let folders: Vec<PathBuf> = parts.iter().map(|p| p.0.to_owned()).collect();
    write(file, &Manifest::parse(text.as_bytes()).unwrap(), &folders, key).unwrap();
}

/// A plugin package holding one signed build for this platform, for each (ID, version); `claim` more fields of each plugin.
fn plugin_package(file: &Path, build: &Path, plugins: &[(&str, &str)], claim: &str, key: Option<&Key>) {
    let folder = file.with_extension("parts");
    let leaf = build.file_name().unwrap().to_str().unwrap();
    put(&folder.join(leaf), fs::read(build).unwrap());
    if claim.contains(r#""ui""#) {
        put(&folder.join(format!("ui/{}/synth-ui", platform())), "ui");
    }
    let digest = bundle_digest(build).unwrap();
    let signatures = signature_file(&fs::read(format!("{}.sig", build.display())).unwrap()).unwrap();
    let (mut listed, mut builds) = (Vec::new(), Vec::new());
    for (id, version) in plugins {
        listed.push(format!(r#"{{"format":"clap","id":"{id}","version":"{version}","name":"KICK Synth"{claim}}}"#));
        let message = build_message("clap", id, version, &platform(), &digest);
        let own: Vec<_> = signatures.iter().filter(|s| oscairn_package::signing::verify(s, &message)).map(|s| format!(r#"{{"key":"{}","signature":"{}"}}"#, s.key, s.signature)).collect();
        builds.push(format!(r#"{{"format":"clap","id":"{id}","version":"{version}","path":"{leaf}","sha256":"{digest}","signatures":[{}]}}"#, own.join(",")));
    }
    let part = format!(r#""kind":"build","platform":"{}","builds":[{}]"#, platform(), builds.join(","));
    package(file, "org.example.synths", r#","release":"1","license":"MIT""#, &listed.join(","), &[(&folder, part)], key);
}

/// An asset library's package of the files in `from`, with its license text.
fn asset_package(file: &Path, id: &str, version: &str, from: &Path, license: &str, key: Option<&Key>) {
    let texts = file.with_extension("licenses");
    put(&texts.join("TERMS"), format!("the terms of {id}"));
    let part = format!(r#""kind":"assets","id":"{id}","version":"{version}","name":"{id}","license":"{license}""#);
    package(file, id, &format!(r#","release":"{version}","license":"{license}""#), "", &[(from, part), (&texts, r#""kind":"licenses""#.into())], key);
}

/// A library's package of (kind, ID, name) items, each from the folder of its ID in `root`.
fn library_package(file: &Path, id: &str, version: &str, root: &Path, items: &[(&str, &str, &str)]) {
    signed_library_package(file, id, version, root, items, None);
}

fn signed_library_package(file: &Path, id: &str, version: &str, root: &Path, items: &[(&str, &str, &str)], key: Option<&Key>) {
    let folder = |kind: &str| if kind == "sound" { "Sounds" } else { "Performances" };
    let list: Vec<_> = items.iter().map(|(kind, item, name)| format!(r#"{{"kind":"{kind}","id":"{item}","name":"{name}","path":"{}/{item}"}}"#, folder(kind))).collect();
    let part = format!(r#""kind":"library","id":"{id}","version":"{version}","name":"{id}","items":[{}]"#, list.join(","));
    package(file, id, &format!(r#","release":"{version}""#), "", &[(root, part)], key);
}

fn sound_text(id: &str, name: &str, origin: &str) -> String {
    let info = format!(r#"{{"id":"{id}","name":"{name}","description":"","tags":[],"color":"","revision":"r","parent":"","origin":{origin},"hash":"{}"}}"#, "0".repeat(64));
    format!(r#"{{"format":"oscairn.sound","version":9,"info":{info},"dependencies":{{"items":[]}},"nodes":[]}}"#)
}

fn sound(root: &Path, id: &str, name: &str) {
    put(&root.join("Sounds").join(id).join("sound.json"), sound_text(id, name, "null"));
}

/// A Performance whose one part is of `sound`, when that is given.
fn performance(root: &Path, id: &str, name: &str, sound: &str) {
    let info = sound_text(id, name, "null").replace("oscairn.sound", "oscairn.performance").replace(r#""version":9"#, r#""version":14"#);
    let nodes = if sound.is_empty() { String::new() } else { format!(r#"{{"key":"n1","plugin":{{"format":"clap","id":"x","version":"1","path":"p"}},"sound":"{sound}"}}"#) };
    put(&root.join("Performances").join(id).join("performance.json"), info.replace(r#""nodes":[]"#, &format!(r#""nodes":[{nodes}]"#)));
}

/// Device "h": the synth from a build of its own that `key` signed, exported as `name`.
fn signed_export(t: &Bench, key: &Key, both: bool, name: &str) -> String {
    let build = t.build(&format!("{name}-build/Synth.clap"), "");
    let mut h = t.device(&format!("{name}-home"));
    synth_part(&mut h, "Synth", &build);
    let version = t.version(&mut h);
    sign(&build, key, &platform(), &[(SYNTH, &version)]);
    if both {
        let theirs = t.build(&format!("{name}-other/Synth.clap"), "\n");
        sign(&theirs, key, &other(), &[(SYNTH, &version)]);
        h.add_plugin_build("clap", SYNTH, &version, &other(), theirs.to_str().unwrap()).unwrap();
    }
    h.make_signing_key("mine").unwrap();
    h.save_performance_to_library("Signed", false).unwrap();
    let mine = ExportSigning { key: "mine".into(), items: true, archive: true };
    assert!(h.export_performance(&t.file(name), false, &mine).unwrap().is_empty(), "a signed export leaves nothing out");
    version
}

#[test]
fn a_signed_export_and_who_is_trusted() {
    let Some(t) = bench("signed") else { return };
    let author = Key::from_seed(&[7; 32]);
    let id = key_id(&author.public_key());
    let version = signed_export(&t, &author, false, "Signed.olib");
    let signed = t.file("Signed.olib");
    let mut h = t.device("Signed.olib-home");
    #[cfg(unix)] // Windows has no such modes
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(t.at("Signed.olib-home/Keys/mine.key")).unwrap().permissions().mode() & 0o777, 0o600, "only the user reads the key");
    }
    let mine = h.signing_keys().unwrap().remove(0);
    assert_eq!((mine.name.as_str(), &mine.id), ("mine", &key_id(&mine.key)));
    assert!(h.make_signing_key("mine").is_err(), "a key is not made over another");
    let m = manifest(Path::new(&signed));
    let library = m.parts.iter().find(|p| p.kind == Kind::Library).unwrap();
    assert!(library.items.iter().all(|i| i.signatures.len() == 1 && i.signatures[0].key == mine.key), "its items are signed with the chosen key");
    let build = m.parts.iter().find(|p| p.kind == Kind::Build).unwrap();
    assert_eq!(build.builds[0].signatures.iter().map(|s| s.key.clone()).collect::<Vec<_>>(), [author.public_key()], "the build's signature from beside it");
    let nobody = ExportSigning { key: "nobody".into(), items: false, archive: true };
    let performance = items(&mut h, "performance")[0].id.clone();
    assert!(h.export_library_item(&performance, &t.file("None.olib"), false, &nobody).is_err() && !t.at("None.olib").exists());
    h.export_library_item(&performance, &t.file("Plain.olib"), false, &ExportSigning::default()).unwrap();
    assert!(Container::open(&t.at("Plain.olib")).unwrap().signature().is_none(), "an export is signed only when the exporter chooses");

    // Its publisher unknown, then trusted for plugins.
    let mut i = t.device("i");
    let unknown = i.archive_contents(&signed).unwrap();
    assert_eq!((unknown.code[0].status.as_str(), &unknown.code[0].key, unknown.signer.status.as_str()), ("unknown", &id, "unknown"));
    let why = refusal(&mut i, &signed, false);
    assert!(why.contains(&format!("by an unknown key {id}")), "{why}");
    i.set_trusted_key(trusted(&author, false)).unwrap();
    let known = i.archive_contents(&signed).unwrap();
    assert_eq!((known.code[0].status.as_str(), known.code[0].key_name.as_str()), ("trusted", "Author"));
    let installed = install(&mut i, &signed, false, false);
    assert!(installed.added == 1 && installed.notes.is_empty() && installed.code[0].status == "trusted", "it installs without asking");
    let stored = t.at("i/Plugins/clap").join(plugin_folder_name(SYNTH, &version)).join(platform()).join("Synth.clap");
    assert_eq!(signers(&stored), [author.public_key()], "the store keeps the build's signature beside it");
    let performance = items(&mut i, "performance")[0].id.clone();
    i.export_library_item(&performance, &t.file("Again.olib"), false, &ExportSigning::default()).unwrap();
    let again = manifest(&t.at("Again.olib"));
    assert_eq!(again.parts.iter().find(|p| p.kind == Kind::Build).unwrap().builds[0].signatures[0].key, author.public_key(), "a re-export carries it");
    let plain = i.archive_contents(&t.file("Plain.olib")).unwrap();
    assert!(plain.code.is_empty() && plain.signer.status == "unsigned", "an archive whose build is here brings no code");
    assert_eq!(install(&mut i, &t.file("Plain.olib"), true, false).added, 1, "unsigned data installs without asking");

    // Its publisher's key revoked: the build is never installed, the items still are.
    let mut j = t.device("j");
    j.set_trusted_key(trusted(&author, true)).unwrap();
    assert_eq!(j.archive_contents(&signed).unwrap().code[0].status, "revoked");
    let installed = install(&mut j, &signed, false, true);
    assert!(installed.added == 1 && installed.code[0].status == "revoked" && installed.notes.len() == 1 && installed.notes[0].contains("revoked"), "{installed:?}");
    assert!(!t.at("j/Plugins/clap").exists(), "refused even with a yes");

    // Its name changed under the signature, every blob as it was.
    as_folder(Path::new(&signed), &t.at("Changed.olib"), &|_| false);
    let changed = fs::read_to_string(t.at("Changed.olib/library.json")).unwrap().replace("\"Signed\"", "\"Signer\"");
    fs::write(t.at("Changed.olib/library.json"), changed).unwrap();
    let why = refusal(&mut i, &t.file("Changed.olib"), false);
    assert!(why.contains("signature"), "{why}");
}

#[test]
fn a_built_in_publisher_key_is_trusted_without_trust_json_and_a_profile_can_hide_it() {
    let Some(t) = bench("builtin") else { return };
    let author = Key::from_seed(&[7; 32]);
    signed_export(&t, &author, false, "Signed.olib");
    let signed = t.file("Signed.olib");
    as_folder(Path::new(&signed), &t.at("Changed.olib"), &|_| false);
    let changed = fs::read_to_string(t.at("Changed.olib/library.json")).unwrap().replace("\"Signed\"", "\"Signer\"");
    fs::write(t.at("Changed.olib/library.json"), changed).unwrap();
    let official = "db87e97dba5b24564c782f473c543681bd87c0818bc2e41f37d1f100f3360d69";
    let built_in = TrustedKey { id: String::new(), key: author.public_key(), name: "Author".into(), scope: ["apps", "content", "plugins"].map(Into::into).to_vec(), revoked: false };

    let mut k = t.device("builtin");
    let keys = k.trusted_keys().unwrap();
    assert!(
        keys.iter().any(|x| x.key == official && x.id == "b284be6bea2fadb1" && x.name == "Oscairn" && !x.revoked && x.scope == ["apps", "content", "plugins"])
            && !t.at("builtin/trust.json").exists(),
        "a fresh device trusts the official publisher, built in, not written to trust.json"
    );
    assert!(refusal(&mut k, &signed, false).contains(&format!("by an unknown key {}", key_id(&author.public_key()))), "another key still asks");
    k.set_built_in_keys(vec![built_in.clone()]);
    let installed = install(&mut k, &signed, false, false);
    assert!(installed.added == 1 && installed.code[0].status == "trusted" && installed.code[0].key_name == "Author" && !t.at("builtin/trust.json").exists());
    let why = refusal(&mut k, &t.file("Changed.olib"), false);
    assert!(why.contains("signature"), "an archive that does not verify is refused all the same: {why}");

    let mut k = t.device("builtin-revoked");
    k.set_built_in_keys(vec![built_in.clone()]);
    k.set_trusted_key(trusted(&author, true)).unwrap();
    let installed = install(&mut k, &signed, false, true);
    assert!(installed.code[0].status == "revoked" && !t.at("builtin-revoked/Plugins").exists(), "revoked in trust.json, the built-in key's build is refused");

    let mut k = t.device("builtin-removed");
    k.set_built_in_keys(vec![built_in.clone()]);
    k.remove_trusted_key(&key_id(&author.public_key())).unwrap();
    assert!(k.trusted_keys().unwrap().iter().any(|x| x.key == author.public_key() && x.scope.is_empty()), "removed, it stays trusted for nothing");
    assert!(refusal(&mut k, &signed, false).contains("by an unknown key"), "and its build asks");

    let mut k = t.device("builtin-profile");
    k.set_built_in_keys(vec![built_in]);
    k.set_device_repositories(&[], true).unwrap();
    assert!(k.trusted_keys().unwrap().iter().all(|x| x.key != author.public_key()), "a profile hiding the official repository leaves the built-in key out");
    assert!(refusal(&mut k, &signed, false).contains("by an unknown key"), "and its build asks");
}

#[test]
fn a_plugin_package_and_its_claim() {
    let Some(t) = bench("package") else { return };
    let (author, stranger) = (Key::from_seed(&[7; 32]), Key::from_seed(&[8; 32]));
    let build = t.build("build/Synth.clap", "");
    sign(&build, &author, &platform(), &[(SYNTH, "1")]);
    let claim = r#","opensStateFrom":"0.5","soundChanges":"Notes no longer stick.""#;
    plugin_package(&t.at("Synth.olib"), &build, &[(SYNTH, "1")], "", Some(&author));
    let mut p = t.device("p");
    let contents = p.archive_contents(&t.file("Synth.olib")).unwrap();
    assert!(contents.kind == "package" && contents.items.is_empty() && contents.code.len() == 1 && contents.code[0].name == "KICK Synth" && contents.code[0].status == "unknown");
    let why = refusal(&mut p, &t.file("Synth.olib"), true);
    assert!(why.contains("by an unknown key") && !t.at("p/Plugins").exists(), "refused without a yes, installing nothing: {why}");
    p.set_trusted_key(trusted(&author, false)).unwrap();
    let installed = install(&mut p, &t.file("Synth.olib"), true, false);
    assert!(installed.added == 0 && installed.notes.is_empty() && installed.code.len() == 1, "{installed:?}");
    let listed = p.installed_plugins().unwrap();
    assert!(listed.len() == 1 && listed[0].name == "KICK Synth" && listed[0].platforms == [platform()] && listed[0].used_by.is_empty(), "{listed:?}");
    assert!(listed[0].opens_state_from.is_empty() && listed[0].claim_key.is_empty(), "a package without a claim records none");
    assert!(p.libraries().unwrap().is_empty(), "asked as a library, it is not one");
    let stored = t.at("p/Plugins/clap").join(plugin_folder_name(SYNTH, "1")).join(platform()).join("Synth.clap");
    synth_part(&mut p, "Synth", &stored);
    assert!(p.session_status().failures.is_empty(), "the installed build plays");

    // The publisher's claim (RFC 0043) is kept only from a package signed whole by a key that signed its builds.
    let claimed = |name: &str, key: Option<&Key>| -> InstalledPlugin {
        plugin_package(&t.at(&format!("{name}.olib")), &build, &[(SYNTH, "1")], claim, key);
        let mut c = t.device(name);
        install(&mut c, &t.file(&format!("{name}.olib")), true, true);
        c.installed_plugins().unwrap().remove(0)
    };
    let kept = claimed("claimed", Some(&author));
    assert_eq!((kept.opens_state_from.as_str(), kept.sound_changes.as_str(), kept.claim_key), ("0.5", "Notes no longer stick.", author.public_key()));
    assert_eq!(claimed("unsigned", None).opens_state_from, "");
    assert_eq!(claimed("stranger", Some(&stranger)).opens_state_from, "");
    let theirs = t.build("theirs/Synth.clap", "\n");
    let mut c = t.device("claimed");
    c.add_plugin_build("clap", SYNTH, "1", &other(), theirs.to_str().unwrap()).unwrap();
    assert_eq!(c.installed_plugins().unwrap()[0].opens_state_from, "0.5", "adding another platform's build keeps the claim");
}

#[test]
fn a_plugins_own_ui_is_kept_at_install_and_read_back_for_its_node() {
    let Some(t) = bench("ui") else { return };
    let build = t.build("build/Synth.clap", "");
    let author = Key::from_seed(&[7; 32]);
    sign(&build, &author, &platform(), &[(SYNTH, "1")]);
    let ui = format!(
        r#","ui":{{"modules":[{{"platforms":["{}"],"path":"ui/{{platform}}/synth-ui"}}],"modes":[{{"id":"full","min":[960,560]}}],"prefer":"custom"}}"#,
        platform()
    );
    plugin_package(&t.at("Synth.olib"), &build, &[(SYNTH, "1")], &ui, Some(&author));
    let mut p = t.device("p");
    p.set_trusted_key(trusted(&author, false)).unwrap();
    install(&mut p, &t.file("Synth.olib"), true, false);
    let folder = t.at("p/Plugins/clap").join(plugin_folder_name(SYNTH, "1"));
    let stored = folder.join(platform()).join("Synth.clap");
    // The UI module folder (`ui/<platform>/`) is installed beside the bundle with its exec bit set (#397).
    let stored_ui_bin = folder.join(platform()).join(format!("ui/{}/synth-ui", platform()));
    assert_eq!(fs::read(&stored_ui_bin).unwrap(), b"ui", "UI module binary installed beside bundle");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(fs::metadata(&stored_ui_bin).unwrap().permissions().mode() & 0o111, 0, "UI module binary is executable");
    }
    let node = p.add("synth", stored.to_str().unwrap(), SYNTH).unwrap();
    let kept = p.plugin_ui(node).unwrap().unwrap(); // the install keeps the manifest's ui block
    assert!(kept.prefer_custom && kept.modes[0].min == (960, 560) && kept.module(&platform()) == Some(0), "{kept:?}");
    // window.info reports it, written again from what was read, and whether a module is built for this platform.
    let info = |s: &mut Session| JsonRpc::new().dispatch(s, format!(r#"{{"jsonrpc":"2.0","id":1,"method":"window.info","params":{{"node":{node}}}}}"#).as_bytes()).unwrap();
    let reply = info(&mut p);
    assert!(reply.contains(&format!(r#""ui":{}"#, kept.text())) && reply.contains(r#""uiModule":true"#), "{reply}");
    // The kept file is read as hostile: one that breaks the rules is no UI, never a fault.
    put(&folder.join("ui.json"), r#"{"modes":[{"id":"full","min":[0,0]}]}"#);
    assert_eq!(p.plugin_ui(node).unwrap(), None);
    let reply = info(&mut p);
    assert!(reply.contains(r#""ui":null,"uiModule":false"#), "{reply}");
    // Keeping an existing build preserves its `ui.json`; storing a new build lacking `ui` removes the old `ui.json`.
    let mut q = t.device("q");
    q.set_trusted_key(trusted(&author, false)).unwrap();
    let unsigned_build = t.build("build/Unsigned.clap", "old-ui");
    put(&t.at("build/Unsigned.clap.sig"), "[]");
    plugin_package(&t.at("UnsignedUi.olib"), &unsigned_build, &[(SYNTH, "1")], &ui, None);
    install(&mut q, &t.file("UnsignedUi.olib"), true, true);
    let q_folder = t.at("q/Plugins/clap").join(plugin_folder_name(SYNTH, "1"));
    let q_ui = q_folder.join("ui.json");
    assert!(q_ui.exists(), "initial install wrote ui.json");
    plugin_package(&t.at("Plain.olib"), &build, &[(SYNTH, "1")], "", Some(&author));
    install(&mut q, &t.file("Plain.olib"), true, false);
    assert!(q_ui.exists(), "kept build preserves its ui.json");
    fs::remove_dir_all(q_folder.join(platform())).unwrap();
    install(&mut q, &t.file("Plain.olib"), true, false);
    assert!(!q_ui.exists(), "storing a build lacking ui removes stale ui.json");
    assert!(!q_folder.join(platform()).join("ui").exists(), "storing a build lacking ui has no ui/ folder");
}

#[test]
fn a_bundle_of_two_plugins_each_at_its_own_version() {
    let Some(t) = bench("bundle") else { return };
    let author = Key::from_seed(&[7; 32]);
    let build = t.build("build/Both.clap", "");
    let plugins = [("org.example.split", "0.4.4"), ("org.example.join", "0.2.1")];
    sign(&build, &author, &platform(), &plugins);
    plugin_package(&t.at("Both.olib"), &build, &plugins, "", Some(&author));
    let mut s = t.device("s");
    s.set_trusted_key(trusted(&author, false)).unwrap();
    let installed = install(&mut s, &t.file("Both.olib"), false, false);
    assert!(installed.notes.is_empty() && installed.code.len() == 2 && installed.code.iter().all(|c| c.status == "trusted"), "{installed:?}");
    let listed: Vec<_> = s.installed_plugins().unwrap().into_iter().map(|p| (p.id, p.version)).collect();
    assert_eq!(listed, [("org.example.join".into(), "0.2.1".into()), ("org.example.split".into(), "0.4.4".to_owned())]);
    for (id, version) in plugins {
        let stored = t.at("s/Plugins/clap").join(plugin_folder_name(id, version)).join(platform()).join("Both.clap");
        assert_eq!(bundle_digest(&stored).unwrap(), bundle_digest(&build).unwrap(), "{id}: the whole bundle in its own folder");
    }
}

/// RFC 0031: a plugin version installed here is its signers'.
#[test]
fn another_keys_build_of_a_version_here_is_left_out() {
    let Some(t) = bench("foreign") else { return };
    let (author, stranger) = (Key::from_seed(&[7; 32]), Key::from_seed(&[8; 32]));
    let version = signed_export(&t, &author, false, "Here.olib");
    signed_export(&t, &author, true, "Both.olib");
    signed_export(&t, &stranger, true, "Foreign.olib");
    let mut q = t.device("q");
    q.set_trusted_key(trusted(&author, false)).unwrap();
    let store = t.at("q/Plugins/clap").join(plugin_folder_name(SYNTH, &version));
    assert!(install(&mut q, &t.file("Here.olib"), false, false).notes.is_empty() && store.join(platform()).exists());
    let foreign = install(&mut q, &t.file("Foreign.olib"), false, true);
    let note = format!("({}) is signed by {}, not by {} (Author), who signed the", other(), key_id(&stranger.public_key()), key_id(&author.public_key()));
    assert!(foreign.notes.len() == 1 && foreign.notes[0].contains(&note) && foreign.notes[0].ends_with("installed here; it was not installed"), "{:?}", foreign.notes);
    assert!(!store.join(other()).exists() && signers(&store.join(platform()).join("Synth.clap")) == [author.public_key()], "nothing of it stored or replaced");
    assert!(foreign.added == 1 && foreign.code.iter().all(|c| c.key != key_id(&stranger.public_key())), "the rest installs");
    assert!(install(&mut q, &t.file("Both.olib"), false, false).notes.is_empty(), "the same key's build for the other platform is added");
    assert_eq!(signers(&store.join(other()).join("Synth.clap")), [author.public_key()]);
}

/// An item ID that needs escaping: installing rewrites part pointers as text, so such an ID is refused.
#[test]
fn an_item_id_that_needs_escaping_is_refused() {
    let Some(t) = bench("escaped") else { return };
    let root = t.at("k-root");
    sound(&root, "abQcd", "Bass");
    performance(&root, "perf", "Set", "abQcd");
    library_package(&t.at("Plain.olib"), "k.esc", "1", &root, &[("sound", "abQcd", "Bass"), ("performance", "perf", "Set")]);
    as_folder(&t.at("Plain.olib"), &t.at("Escaped.olib"), &|_| false);
    let text = fs::read_to_string(t.at("Escaped.olib/library.json")).unwrap().replacen("abQcd", "ab\\\"cd", 1);
    fs::write(t.at("Escaped.olib/library.json"), text).unwrap();
    let mut k = t.device("k");
    let why = refusal(&mut k, &t.file("Escaped.olib"), false);
    assert!(why.contains("an item's kind, ID or path is wrong"), "{why}");
    assert!(items(&mut k, "sound").is_empty() && items(&mut k, "performance").is_empty(), "installing nothing");
}

#[test]
fn a_library_id_names_its_folder() {
    let Some(t) = bench("dotted") else { return };
    let root = t.at("l-root");
    sound(&root, "tone", "Tone");
    library_package(&t.at("Dotted.olib"), "com.example.pack", "1", &root, &[("sound", "tone", "Tone")]);
    library_package(&t.at("Cased.olib"), "Com.Example.Pack", "1", &root, &[("sound", "tone", "Tone")]);
    let mut l = t.device("l");
    assert_eq!(install(&mut l, &t.file("Dotted.olib"), true, false).added, 1);
    let folder = t.at("l/Libraries/com.example.pack");
    assert!(folder.is_dir(), "the folder is the ID, dots and all");
    assert_eq!(l.library_query(&LibraryQuery { source: "com.example.pack".into(), ..LibraryQuery::default() }).unwrap().total, 1);
    // An ID differing only in case names the same folder on some file systems: refused there, never mixed in; else apart.
    let second = l.install_archive(&t.file("Cased.olib"), true, &[], false, None);
    let listed = l.libraries().unwrap();
    assert!(listed.iter().any(|x| x.id == "com.example.pack"), "the first library is still listed: {listed:?}");
    match second {
        Err(InstallError::Failed(why)) => assert!(why.contains("another library") && listed.len() == 1 && listed[0].items == 1, "{why}"),
        other => assert!(other.is_ok() && listed.len() == 2, "{other:?}"),
    }
    l.uninstall_library("com.example.pack").unwrap();
    assert!(l.libraries().unwrap().iter().all(|x| x.id != "com.example.pack"), "and it is uninstalled");
}

#[test]
#[cfg(unix)] // symlinks, which Windows gives only to administrators
fn a_link_where_an_item_goes_is_kept() {
    let Some(t) = bench("links") else { return };
    let root = t.at("m-root");
    sound(&root, "one", "One");
    performance(&root, "two", "Two", "");
    library_package(&t.at("Cut.olib"), "m.cut", "1", &root, &[("sound", "one", "One"), ("performance", "two", "Two")]);
    let mut m = t.device("m");
    let link = |at: &str| {
        fs::create_dir_all(t.at(at).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(t.at("nowhere"), t.at(at)).unwrap();
    };
    link("m/Performances/Two.oscairn");
    assert_eq!(install(&mut m, &t.file("Cut.olib"), false, false).added, 2);
    assert!(t.at("m/Performances/Two.oscairn").is_symlink() && items(&mut m, "performance").len() == 1, "installed beside a dangling link");
    let there = "m/Libraries/m.cut/Performances/two";
    link(there);
    let linked = install(&mut m, &t.file("Cut.olib"), true, false);
    assert!((linked.added, linked.skipped) == (1, 1) && t.at(there).is_symlink(), "a library's link stays as what is there");
    fs::remove_file(t.at(there)).unwrap();
    assert_eq!(install(&mut m, &t.file("Cut.olib"), true, false).added, 1, "the item comes back once the way is clear");
    assert_eq!(m.libraries().unwrap()[0].items, 2);
    assert!(!t.at("nowhere").exists());
}

/// A skipped Sound whose copy's ID is the archive's own: rewriting a pointer to itself must still end.
#[test]
fn a_copy_under_the_archives_own_id_is_skipped() {
    let Some(t) = bench("same") else { return };
    let root = t.at("n-root");
    sound(&root, "same", "Same");
    performance(&root, "set", "Set", "same");
    library_package(&t.at("Same.olib"), "n.same", "1", &root, &[("sound", "same", "Same"), ("performance", "set", "Set")]);
    let origin = format!(r#"{{"library":"n.same","item":"same","hash":"{}"}}"#, "0".repeat(64));
    put(&t.at("n/Sounds/Same.osound/sound.json"), sound_text("same", "Same", &origin));
    let mut n = t.device("n");
    assert_eq!(items(&mut n, "sound")[0].id, "same");
    let installed = install(&mut n, &t.file("Same.olib"), false, false);
    assert_eq!((installed.added, installed.skipped), (1, 1));
    let document = Path::new(&items(&mut n, "performance")[0].path).join("performance.json");
    assert!(fs::read_to_string(document).unwrap().contains(r#""sound":"same""#), "its part points at the copy");
}

/// RFC 0031's Updates: a locked library's new version replaces, adds and drops items; nothing else moves.
#[test]
#[cfg(unix)] // hard links compared by inode
fn a_librarys_new_version() {
    let Some(t) = bench("update") else { return };
    use std::os::unix::fs::MetadataExt;
    let mut o = t.device("o");
    let saved = o.save_performance_to_library("Set", false).unwrap(); // one that opens
    let document = fs::read_to_string(Path::new(&items(&mut o, "performance")[0].path).join("performance.json")).unwrap();
    o.delete_library_item(&saved).unwrap();
    for (version, sounds) in [("1", [("changed", "Changed 1"), ("kept", "Kept"), ("removed", "Removed")]), ("2", [("changed", "Changed 2"), ("kept", "Kept"), ("added", "Added")])] {
        let root = t.at(&format!("v{version}"));
        let set = format!("Set {version}");
        let text = document.replace(&format!(r#""id":"{saved}""#), r#""id":"set""#).replace(r#""name":"Set""#, &format!(r#""name":"{set}""#));
        put(&root.join("Performances/set/performance.json"), text);
        let mut list = vec![("performance", "set", set.as_str())];
        for (id, name) in sounds {
            sound(&root, id, name);
            list.push(("sound", id, name));
        }
        library_package(&t.at(&format!("Pack{version}.olib")), "o.pack", version, &root, &list);
    }
    let folder = t.at("o/Libraries/o.pack");
    let inode = |id: &str| fs::metadata(folder.join("Sounds").join(id)).unwrap().ino();
    let name = |o: &mut Session, id: &str| o.library_query(&LibraryQuery::default()).unwrap().items.into_iter().find(|i| i.item.id == id).map(|i| i.item.name);
    assert_eq!(install(&mut o, &t.file("Pack1.olib"), true, false).added, 4);
    o.library_favorite("changed", true).unwrap();
    o.load_performance_from_library("set", false).unwrap();
    let (kept, changed) = (inode("kept"), inode("changed"));
    let again = install(&mut o, &t.file("Pack1.olib"), true, false);
    assert_eq!((again.added, again.skipped, inode("kept"), inode("changed")), (0, 4, kept, changed), "the same version again replaces nothing");
    let updated = install(&mut o, &t.file("Pack2.olib"), true, false);
    assert_eq!((updated.added, updated.skipped, o.libraries().unwrap()[0].items), (3, 1, 4));
    assert_eq!((name(&mut o, "changed").as_deref(), name(&mut o, "set").as_deref(), name(&mut o, "added").as_deref()), (Some("Changed 2"), Some("Set 2"), Some("Added")));
    assert!(inode("changed") != changed && inode("kept") == kept, "a revised item is swapped in, an unchanged one left in place");
    assert!(name(&mut o, "removed").is_none() && !folder.join("Sounds/removed").exists(), "one the new version no longer has goes");
    let hidden = |f: &Path| fs::read_dir(f).unwrap().any(|e| e.unwrap().file_name().to_str().unwrap().starts_with('.'));
    assert!(!hidden(&folder) && !hidden(&folder.join("Sounds")) && !hidden(&folder.join("Performances")), "nothing half-made is left");
    let favorites = o.library_query(&LibraryQuery { favorites: true, ..LibraryQuery::default() }).unwrap().items;
    assert_eq!(favorites.iter().map(|i| i.item.id.as_str()).collect::<Vec<_>>(), ["changed"], "the user's favorite stays");
    assert_eq!(o.performance_info().name, "Set 1", "the open Performance plays on as it was opened");
    assert_ne!(o.save_performance_to_library("", false).unwrap(), "set", "and saving it makes a new one");
    assert_eq!(name(&mut o, "set").as_deref(), Some("Set 2"));
}

#[test]
#[cfg(unix)] // hard links compared by inode, and file modes
fn an_asset_library_its_versions_and_who_needs_it() {
    let Some(t) = bench("assets") else { return };
    use std::os::unix::fs::MetadataExt;
    let author = Key::from_seed(&[7; 32]);
    let files = t.at("factory");
    put(&files.join("patches/Saw Lead.fxp"), "patch bytes");
    put(&files.join("wavetables/basic.wt"), "table bytes");
    asset_package(&t.at("Factory1.olib"), "org.test.factory", "1.0", &files, "MIT", Some(&author));
    let build = t.build("build/Analog.clap", "");
    sign(&build, &author, &platform(), &[(SYNTH, "1")]);
    plugin_package(&t.at("Analog.olib"), &build, &[(SYNTH, "1")], r#","assets":[{"id":"org.test.factory","version":"1.0"}]"#, Some(&author));
    let mut l = t.device("l");
    let early = install(&mut l, &t.file("Analog.olib"), false, true);
    assert!(early.notes.len() == 1 && early.notes[0].contains("needs the asset library org.test.factory 1.0 or later, which is not installed"), "{:?}", early.notes);
    assert_eq!(install(&mut l, &t.file("Factory1.olib"), false, false).added, 2);
    let tree = t.at("l/AssetLibraries/org.test.factory");
    let registered: Vec<_> = l.asset_libraries().unwrap().into_iter().map(|a| (a.id, a.files)).filter(|a| a.0 != "user").collect();
    assert_eq!(registered, [("org.test.factory".to_owned(), 2)], "listed under its own ID");
    let (here, stored) = (fs::metadata(tree.join("1.0/wavetables/basic.wt")).unwrap(), fs::metadata(t.at("l/assets/store").join(sha256(b"table bytes"))).unwrap());
    assert!(here.ino() == stored.ino() && here.mode() & 0o222 == 0, "its tree is read-only links to the store's files");
    assert!(install(&mut l, &t.file("Analog.olib"), false, true).notes.is_empty(), "with it installed, nothing is missing");

    put(&files.join("wavetables/basic.wt"), "table bytes, fixed");
    asset_package(&t.at("Factory1.1.olib"), "org.test.factory", "1.1", &files, "MIT", Some(&author));
    install(&mut l, &t.file("Factory1.1.olib"), false, false);
    assert!(tree.join("1.1/wavetables/basic.wt").exists() && !tree.join("1.0").exists(), "a newer version replaces the old tree");
    // One byte of a pack changed, the manifest as signed.
    let changed = t.at("Tampered.olib");
    as_folder(&t.at("Factory1.1.olib"), &changed, &|_| false);
    let m = manifest(&changed);
    let c = Container::open(&changed).unwrap();
    let listing = String::from_utf8(c.blob_bytes(&m.parts[0].listing, m.parts[0].listing_size).unwrap()).unwrap();
    let pack = &listing[listing.find(r#""packs":[{"sha256":""#).unwrap() + 20..][..64];
    let blob = changed.join("blobs").join(&pack[..2]).join(pack);
    let mut bytes = fs::read(&blob).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&blob, bytes).unwrap();
    let why = refusal(&mut l, &t.file("Tampered.olib"), false);
    assert!(why.contains("not what its listing says"), "{why}");
    assert_eq!(fs::read(tree.join("1.1/wavetables/basic.wt")).unwrap(), b"table bytes, fixed", "the installed library is as it was");

    // Collection takes it only once no plugin package here needs it.
    assert!(l.collect_assets(true).unwrap().libraries.is_empty() && tree.exists());
    assert!(l.uninstall_asset_library("org.test.factory").is_err());
    l.remove_plugin("clap", SYNTH, "1", "").unwrap();
    assert_eq!(l.collect_assets(false).unwrap().libraries, ["org.test.factory"]);
    assert!(tree.exists(), "a preview removes nothing");
    l.collect_assets(true).unwrap();
    assert!(!tree.exists() && !t.at("l/assets/store").join(sha256(b"table bytes, fixed")).exists(), "and its stored files go with it");
}

/// A library or asset library of an installed ID belongs to the key that installed it: another key's, and an older version, are refused.
#[test]
fn a_library_and_an_asset_library_are_owned_by_the_key_that_installed_them() {
    let Some(t) = bench("owners") else { return };
    let (mine, theirs) = (Key::from_seed(&[7; 32]), Key::from_seed(&[8; 32]));
    put(&t.at("m-files/a.wt"), "owned table bytes");
    let mut m = t.device("m");
    let pack = |name: &str, version: &str, key: &Key| {
        asset_package(&t.at(name), "org.example.owned", version, &t.at("m-files"), "MIT", Some(key));
        t.file(name)
    };
    install(&mut m, &pack("Owned-1.0.olib", "1.0", &mine), false, false);
    let other = refusal(&mut m, &pack("Taken-1.1.olib", "1.1", &theirs), false);
    assert!(other.contains("another publisher") && t.at("m/AssetLibraries/org.example.owned/1.0").is_dir(), "another key's asset library of an installed ID is refused: {other}");
    let older = install(&mut m, &pack("Owned-0.9.olib", "0.9", &mine), false, false);
    assert!(older.notes.iter().any(|n| n.contains("the newer 1.0 here is kept")) && t.at("m/AssetLibraries/org.example.owned/1.0").is_dir() && !t.at("m/AssetLibraries/org.example.owned/0.9").exists(), "an older version leaves the newer: {older:?}");
    install(&mut m, &pack("Owned-1.1.olib", "1.1", &mine), false, false);
    assert!(t.at("m/AssetLibraries/org.example.owned/1.1").is_dir(), "the owner's newer version installs");

    sound(&t.at("owners-files"), "n.sound", "Bass");
    let lib = |name: &str, id: &str, key: Option<&Key>| {
        // A version of its own, as a different key's package would have: the same version and files is one already here.
        let version = if key.is_some_and(|k| k.public_key() == theirs.public_key()) { "2" } else { "1" };
        signed_library_package(&t.at(name), id, version, &t.at("owners-files"), &[("sound", "n.sound", "Bass")], key);
        t.file(name)
    };
    let mut o = t.device("owners");
    install(&mut o, &lib("O-lib.olib", "org.example.lib", Some(&mine)), true, false);
    assert!(t.at("owners/Libraries/org.example.lib").is_dir(), "a signed library installs");
    let other = refusal(&mut o, &lib("O-other.olib", "org.example.lib", Some(&theirs)), true);
    assert!(other.contains("another publisher"), "another key's library of an installed ID is refused: {other}");
    install(&mut o, &lib("O-free.olib", "org.example.free", None), true, false);
    let claimed = refusal(&mut o, &lib("O-claim.olib", "org.example.free", Some(&theirs)), true);
    assert!(claimed.contains("installed here unsigned"), "a signed package does not take over an unsigned library unasked: {claimed}");
    fs::create_dir_all(t.at("owners/Libraries/org.example.manual/Sounds")).unwrap();
    let manual = refusal(&mut o, &lib("O-manual.olib", "org.example.manual", Some(&mine)), true);
    assert!(manual.contains("installed here unsigned"), "a library here with no owner known is not claimed unasked: {manual}");
}

/// RFC 0009 step 4: collection works from explicit roots. A library Sound, the open Performance, a Performance saved outside the
/// library (also while its drive is away) and a plugin package in the store each keep the asset libraries they use; uninstalling a
/// used library is refused, naming the user. (The C++ test's library "installed by hand" has no format 4 counterpart: a library
/// package's asset part always installs as a dependency.)
#[test]
fn collection_keeps_what_the_roots_use_and_removes_the_rest() {
    let Some(t) = bench("collect") else { return };
    let Some(plugin) = std::env::var_os("OSCAIRN_TEST_PLUGIN").filter(|p| !p.is_empty()) else { return };
    let sampler = Path::new(&plugin).with_file_name("oscairn-test-sampler.clap");
    if !sampler.exists() {
        eprintln!("oscairn-test-sampler.clap not beside the Basic Synth: skipped");
        return;
    }
    let author = Key::from_seed(&[7; 32]);
    let mut q = t.device("q");
    q.use_own_assets();
    for (n, id) in ["org.test.unused", "org.test.item", "org.test.gig", "org.test.needed"].into_iter().enumerate() {
        put(&t.at(&format!("q-{id}/tone.wav")), wav(n as u16 + 1));
        put(&t.at(&format!("q-{id}/notes.txt")), id);
        asset_package(&t.at(&format!("{id}.olib")), id, "1", &t.at(&format!("q-{id}")), "MIT", Some(&author));
        install(&mut q, &t.file(&format!("{id}.olib")), false, false);
    }
    let blob = |id: &str| t.at("q/assets/store").join(sha256(id.as_bytes())).exists();
    // A library Sound uses org.test.item.
    let part = synth_part(&mut q, "Keys", &t.fixture);
    q.save_part_as_sound(part, "Keys", false).unwrap();
    use_asset(&mut q, &[("org.test.item", "notes.txt", &sha256(b"org.test.item"))]);
    let node = q.parts()[0].chain[0];
    q.remove(node, false).unwrap();
    q.commit().unwrap();
    // The test sampler plays org.test.gig, and the Performance is saved outside the library.
    let player = q.add("player", sampler.to_str().unwrap(), "").unwrap();
    let sound = q.prepare_sound(player, "Gig", &[], "", "", "<region> sample=tone.wav\n", "org.test.gig", "").map_err(|e| e.message).unwrap();
    assert!(q.select_sound(player, sound, -1).map_err(|e| e.message).unwrap());
    q.commit().unwrap();
    let (drive, gig) = (t.at("q-drive"), t.at("q-drive/Shows/Gig"));
    fs::create_dir_all(gig.parent().unwrap()).unwrap();
    q.save_performance(gig.to_str().unwrap()).unwrap();
    assert!(fs::read_to_string(gig.join("performance.json")).unwrap().contains("org.test.gig"), "the saved Performance lists the library");
    // A plugin package needing org.test.needed.
    let build = t.build("q-build/Needs.clap", "");
    sign(&build, &author, &platform(), &[(SYNTH, "1")]);
    plugin_package(&t.at("Needs.olib"), &build, &[(SYNTH, "1")], r#","assets":[{"id":"org.test.needed","version":"1"}]"#, Some(&author));
    install(&mut q, &t.file("Needs.olib"), false, true);

    let used_by = |q: &Session, id: &str| q.uninstall_asset_library(id).unwrap_err();
    assert!(used_by(&q, "org.test.item").contains("the asset library org.test.item is used by Keys"));
    assert!(used_by(&q, "org.test.needed").contains("org.test.needed is used by "));
    let gig_users = used_by(&q, "org.test.gig");
    assert!(gig_users.contains("the open Performance") && gig_users.contains(gig.to_str().unwrap()), "the open Performance and the saved one use the sampler's: {gig_users}");
    let preview = q.collect_assets(false).unwrap();
    assert!(preview.libraries == ["org.test.unused"] && preview.bytes > 0 && blob("org.test.unused"), "a preview names only the unused dependency, removing nothing");
    assert!(t.at("q/AssetLibraries/org.test.item").exists(), "refused, the used library is still there");
    // Only the saved Performance holds org.test.gig now, also while its drive is away.
    q.remove(player, false).unwrap();
    q.commit().unwrap();
    let saved_only = used_by(&q, "org.test.gig");
    assert!(saved_only.contains(gig.to_str().unwrap()) && !saved_only.contains("the open Performance"), "the saved Performance alone: {saved_only}");
    fs::rename(&drive, t.at("q-away")).unwrap();
    let first = q.collect_assets(true).unwrap();
    assert!(
        first.libraries == ["org.test.unused"] && !blob("org.test.unused") && blob("org.test.gig") && blob("org.test.item") && blob("org.test.needed"),
        "collection removes the unused dependency and its stored files, keeping the rest: {:?}",
        first.libraries
    );
    fs::rename(t.at("q-away"), &drive).unwrap();
    // Its Performance deleted and the plugin package removed: then they go too.
    fs::remove_dir_all(&gig).unwrap();
    q.remove_plugin("clap", SYNTH, "1", "").unwrap();
    let second = q.collect_assets(true).unwrap();
    assert!(second.libraries == ["org.test.gig", "org.test.needed"] && !blob("org.test.gig") && !blob("org.test.needed") && blob("org.test.item"), "with their last root gone they are collected: {:?}", second.libraries);
}

/// One bundle holding two plugins (Oscairn's Splitters), packed once by oscairn-sign with each plugin signed, under the AGPL, with its license
/// text and source; both install into the store, list, and play from it; a second AGPL plugin from another repository exports with its own source.
#[test]
fn one_bundle_of_two_plugins_is_packed_once_installed_each_and_exported_with_its_own_source() {
    let Some(t) = bench("splitters") else { return };
    let (Some(tool), Some(plugin)) = (std::env::var_os("OSCAIRN_TEST_SIGN").filter(|p| !p.is_empty()), std::env::var_os("OSCAIRN_TEST_PLUGIN").filter(|p| !p.is_empty())) else { return };
    let splitters = Path::new(&plugin).with_file_name("oscairn-splitters.clap");
    if !splitters.exists() {
        eprintln!("oscairn-splitters.clap not beside the Basic Synth: skipped");
        return;
    }
    let run = |args: &[&str]| {
        let out = std::process::Command::new(&tool).args(args).output().unwrap();
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };
    let key_file = t.file("author.key");
    assert!(run(&["key", &key_file]).0, "the author's key is made");
    let author_seed = fs::read_to_string(&key_file).unwrap();
    let author = Key::from_seed(&oscairn_package::signing::unhex::<32>(author_seed.lines().nth(1).unwrap()).unwrap());
    let build = t.at("s-build/oscairn-splitters.clap");
    put(&build, fs::read(&splitters).unwrap());
    let mut probe = t.device("s-probe");
    let node = probe.add("split", build.to_str().unwrap(), "org.oscairn.split").unwrap();
    let part = probe.add_part("Split", PartInput::default(), None).unwrap();
    probe.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    probe.commit().unwrap();
    let version = t.version(&mut probe);
    drop(probe);
    let (build_text, platform_text) = (build.to_str().unwrap().to_owned(), platform());
    let (signed, why) = run(&["build", &key_file, "clap", "org.oscairn.split,org.oscairn.join", &version, &platform_text, &build_text]);
    assert!(signed && signers(&build).len() == 2, "the bundle is signed for each plugin: {why}");

    let copying = t.file("s-build/COPYING");
    fs::write(&copying, "GNU AFFERO GENERAL PUBLIC LICENSE\n").unwrap();
    let (package, target) = (t.file("Splitters.olib"), format!("{platform_text}={build_text}"));
    let pack = |to: &str, options: &[&str]| {
        let mut args = vec!["plugin-package", "--key", &key_file, "--license", "AGPL-3.0-or-later"];
        args.extend_from_slice(options);
        args.extend(["--plugin", "org.oscairn.split", "Oscairn Split", "--plugin", "org.oscairn.join", "Oscairn Join", to, "clap", "org.oscairn.splitters", &version, "Oscairn Splitters", &target]);
        run(&args)
    };
    let without = t.file("Without.olib");
    let (ok, why) = pack(&without, &["--license-file", &copying]);
    assert!(!ok && why.contains("come without their source") && !Path::new(&without).exists(), "an AGPL plugin package without its source is refused: {why}");
    let (ok, why) = pack(&without, &["--source", "https://github.com/oscairn/oscairn", "v0.1.0"]);
    assert!(!ok && why.contains("or a licenses part") && !Path::new(&without).exists(), "an AGPL plugin package without its license text is refused: {why}");
    let revision = "0123456789abcdef0123456789abcdef01234567";
    let (ok, why) = pack(&package, &["--license-file", &copying, "--source", "https://github.com/oscairn/oscairn", revision]);
    assert!(ok && why.contains(&format!("packed org.oscairn.splitters {version} with 2 parts")), "oscairn-sign packs a bundle with two plugins: {why}");
    let read = manifest(Path::new(&package));
    let builds = &read.parts[0].builds;
    assert!(read.id == "org.oscairn.splitters" && read.plugins.len() == 2 && builds.len() == 2 && builds[0].path == builds[1].path && builds.iter().all(|b| b.signatures.len() == 1), "the bundle is in it once, listed and signed for each plugin");
    assert!(read.license == "AGPL-3.0-or-later" && read.source_url == "https://github.com/oscairn/oscairn" && read.source_revision == revision && read.parts.iter().any(|p| p.kind == Kind::Licenses), "it carries its license, its license text and its source");
    let (lister, list) = if cfg!(windows) { ("tar", "-tf") } else { ("unzip", "-Z1") }; // Windows has bsdtar, no unzip
    let listed = std::process::Command::new(lister).args([list, &package]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&listed.stdout).lines().count(), 6, "the archive holds the bundle once, and the license text (manifest, signature, and each part's listing and pack)");
    // A signature over another ID, such as a preset-discovery provider's, is not packed.
    let provider = t.at("s-provider/oscairn-splitters.clap");
    put(&provider, fs::read(&splitters).unwrap());
    let provider_text = provider.to_str().unwrap().to_owned();
    run(&["build", &key_file, "clap", "org.oscairn.split,org.oscairn.join,org.oscairn.splitters.presets", &version, &platform_text, &provider_text]);
    let extra = t.file("Provider.olib");
    let (ok, why) = run(&["plugin-package", "--license", "MIT", "--plugin", "org.oscairn.split", "Split", "--plugin", "org.oscairn.join", "Join", &extra, "clap", "org.oscairn.splitters", &version, "Splitters", &format!("{platform_text}={provider_text}")]);
    assert!(!ok && why.contains("is not over this build of any --plugin") && !Path::new(&extra).exists(), "a signature over an ID not packed is refused: {why}");

    let other = t.build("s-other/Kick.clap", "");
    let other_text = other.to_str().unwrap().to_owned();
    let mut p = t.device("s-other-probe");
    synth_part(&mut p, "Other", &other);
    let other_version = t.version(&mut p);
    drop(p);
    let (ok, why) = run(&["build", &key_file, "clap", SYNTH, &other_version, &platform_text, &other_text]);
    assert!(ok, "the other plugin is signed: {why}");
    // The data folder is the process's: every probe is done before the device "s" is made.
    let mut s = t.device("s");
    s.set_trusted_key(trusted(&author, false)).unwrap();
    let contents = s.archive_contents(&package).unwrap();
    assert!(contents.license == "AGPL-3.0-or-later" && contents.source_url == "https://github.com/oscairn/oscairn" && contents.source_revision.len() == 40, "its contents give its license and source");
    let installed = install(&mut s, &package, false, false);
    assert!(installed.notes.is_empty() && installed.code.len() == 2 && installed.code.iter().all(|c| c.status == "trusted"), "both plugins install, each trusted: {installed:?}");
    let list = s.installed_plugins().unwrap();
    assert!(list.len() == 2 && list[0].id == "org.oscairn.join" && list[1].id == "org.oscairn.split" && list.iter().all(|p| p.platforms == [platform()]), "the store lists each plugin");
    let stored = |id: &str| t.at("s/Plugins/clap").join(plugin_folder_name(id, &version)).join(platform()).join("oscairn-splitters.clap");
    let (split, join) = (stored("org.oscairn.split"), stored("org.oscairn.join"));
    assert!(bundle_digest(&split).unwrap() == bundle_digest(&build).unwrap() && bundle_digest(&join).unwrap() == bundle_digest(&build).unwrap(), "each has the whole bundle in the store");
    assert!(split.parent().unwrap().parent().unwrap().join("Licenses/COPYING").exists() && join.parent().unwrap().parent().unwrap().join("Licenses/COPYING").exists(), "and the license text beside it");
    s.add("split", split.to_str().unwrap(), "org.oscairn.split").unwrap();
    s.add("join", join.to_str().unwrap(), "org.oscairn.join").unwrap();
    s.commit().unwrap();
    assert!(s.session_status().failures.is_empty(), "both load from the store");

    // A second copyleft plugin from another repository: a Performance playing both exports each build part with its own source.
    let other_package = t.file("Other.olib");
    let (ok, why) = run(&[
        "plugin-package", "--key", &key_file, "--license", "AGPL-3.0-or-later", "--license-file", &copying, "--source", "https://example.com/other", &"1".repeat(40), &other_package, "clap", SYNTH, &other_version, "KICK Synth",
        &format!("{platform_text}={other_text}"),
    ]);
    assert!(ok, "a second AGPL plugin package, from another repository: {why}");
    assert_eq!(install(&mut s, &other_package, false, false).code.len(), 1);
    let other_stored = t.at("s/Plugins/clap").join(plugin_folder_name(SYNTH, &other_version));
    s.add("other", other_stored.join(platform()).join("Kick.clap").to_str().unwrap(), SYNTH).unwrap();
    s.commit().unwrap();
    let pair = t.file("Pair.olib");
    s.export_performance(&pair, false, &ExportSigning::default()).unwrap();
    let exported = manifest(Path::new(&pair));
    let source_of = |id: &str| exported.parts.iter().find(|p| p.builds.iter().any(|b| b.id == id)).map(|p| format!("{} {}", p.source_url, p.source_revision)).unwrap_or_default();
    assert_eq!(source_of("org.oscairn.split"), format!("https://github.com/oscairn/oscairn {revision}"));
    assert_eq!(source_of(SYNTH), format!("https://example.com/other {}", "1".repeat(40)), "two AGPL plugins from two repositories export, each build part with its own source");
    // Without its source, a copyleft build part is refused, and no archive is left.
    fs::remove_file(other_stored.join("source.json")).unwrap();
    let refused = t.file("Refused.olib");
    let why = s.export_performance(&refused, false, &ExportSigning::default()).unwrap_err();
    assert!(why.contains("has no source") && !Path::new(&refused).exists(), "a copyleft build with no source is refused by an export: {why}");
}

/// RFC 0009 step 4: no restriction on export. A library exported carries what its items use from installed libraries: the
/// Sound, the samples whatever their license, and each asset library's license texts.
#[test]
fn an_exported_library_carries_what_its_items_use() {
    let Some(t) = bench("carries") else { return };
    put(&t.at("free/free.wav"), wav(2));
    put(&t.at("vendor/piano.wav"), wav(3));
    asset_package(&t.at("Free.olib"), "org.test.free", "1", &t.at("free"), "CC-BY-4.0", None);
    asset_package(&t.at("Vendor.olib"), "org.test.vendor", "2", &t.at("vendor"), "LicenseRef-Vendor", None);
    let (free, piano) = (sha256(&wav(2)), sha256(&wav(3)));
    // The library Factory: a Sound playing a sample of each.
    let mut a = t.device("s1");
    install(&mut a, &t.file("Free.olib"), false, false);
    install(&mut a, &t.file("Vendor.olib"), false, false);
    let part = synth_part(&mut a, "Pad", &t.fixture);
    let pad = a.save_part_as_sound(part, "Pad", false).unwrap().id;
    use_asset(&mut a, &[("org.test.free", "free.wav", &free), ("org.test.vendor", "piano.wav", &piano)]);
    assert!(a.export_library(&t.file("Factory.olib"), "Factory", &[], &ExportSigning::default()).unwrap().is_empty());
    // The user's device: all of them, and a Performance of their own from Factory's Sound, exported as the library Mine.
    let mut b = t.device("s2");
    install(&mut b, &t.file("Free.olib"), false, false);
    install(&mut b, &t.file("Vendor.olib"), false, false);
    install(&mut b, &t.file("Factory.olib"), true, true);
    b.part_from_sound(&pad).unwrap();
    let song = b.save_performance_to_library("Song", false).unwrap();
    assert_eq!(b.export_library(&t.file("Mine.olib"), "Mine", &[], &ExportSigning::default()).unwrap(), Vec::<String>::new());
    let m = manifest(&t.at("Mine.olib"));
    let ids: Vec<_> = m.parts.iter().flat_map(|p| &p.items).map(|i| i.id.as_str()).collect();
    assert!(ids.len() == 2 && ids.contains(&song.as_str()) && ids.contains(&pad.as_str()), "{ids:?}");
    let unpacked = oscairn_package::read::read(&Container::open(&t.at("Mine.olib")).unwrap(), &t.at("unpacked"), &Default::default()).unwrap();
    let texts = m.parts.iter().zip(&unpacked.parts).find_map(|(p, s)| match s {
        oscairn_package::read::PartState::Read { root, .. } if p.kind == Kind::Licenses => Some(root.clone()),
        _ => None,
    });
    let texts = texts.unwrap();
    for id in ["org.test.free", "org.test.vendor"] {
        assert_eq!(fs::read_to_string(texts.join(id).join("TERMS")).unwrap(), format!("the terms of {id}"));
    }
    let again = install(&mut b, &t.file("Mine.olib"), false, false);
    assert_eq!((again.added, again.skipped), (0, 2), "installed where it came from, it adds nothing");
    // A device with none of it.
    let mut c = t.device("s3");
    let whole = install(&mut c, &t.file("Mine.olib"), false, true);
    assert_eq!((whole.added, whole.notes), (2, Vec::<String>::new()), "everything resolves from the archive");
    for (hash, name) in [(&free, "free.wav"), (&piano, "piano.wav")] {
        assert_eq!(sha256(&fs::read(t.at("s3/assets/user").join(&hash[..16]).join(name)).unwrap()), **hash);
    }
    let own = items(&mut c, "performance")[0].id.clone();
    c.load_performance_from_library(&own, false).unwrap();
    let copy = items(&mut c, "sound")[0].id.clone();
    assert!(c.parts().len() == 1 && c.parts()[0].from.sound == copy, "its part points at the Sound's copy");
    // A device with the libraries already: only the Performance is new, its part the Sound already here.
    let mut d = t.device("s4");
    install(&mut d, &t.file("Free.olib"), false, false);
    install(&mut d, &t.file("Vendor.olib"), false, false);
    install(&mut d, &t.file("Factory.olib"), true, true);
    let some = install(&mut d, &t.file("Mine.olib"), false, true);
    assert_eq!((some.added, some.skipped, items(&mut d, "sound").len()), (1, 1, 1));
    let own = items(&mut d, "performance")[0].id.clone();
    d.load_performance_from_library(&own, false).unwrap();
    assert_eq!(d.parts()[0].from.sound, pad);
}

/// Two libraries whose Performances share an ID, a newer conversion installed later: the newest installed copy wins.
#[test]
fn the_newest_library_wins_a_shared_id() {
    let Some(t) = bench("shadow") else { return };
    let mut a = t.device("source");
    synth_part(&mut a, "Bass", &t.fixture);
    let shared = a.save_performance_to_library("Old", false).unwrap();
    a.export_library_item(&shared, &t.file("Old.olib"), false, &ExportSigning::default()).unwrap();
    assert_eq!(a.save_performance_to_library("New", false).unwrap(), shared, "the newer save keeps the ID");
    a.export_library(&t.file("New.olib"), "shadownew", &[], &ExportSigning::default()).unwrap();

    let mut b = t.device("host");
    assert_eq!(install(&mut b, &t.file("Old.olib"), true, true).added, 1);
    let second = install(&mut b, &t.file("New.olib"), true, true);
    assert!(second.notes.iter().any(|n| n.contains("shadownew") && n.contains(&shared) && n.contains("newest")), "{:?}", second.notes);
    let opened = |s: &mut Session| {
        s.load_performance_from_library(&shared, false).unwrap();
        s.performance_info().name
    };
    assert_eq!(opened(&mut b), "New");
    let hits = b.library_query(&LibraryQuery { id: shared.clone(), ..LibraryQuery::default() }).unwrap().items;
    assert_eq!(hits.iter().map(|i| i.item.name.as_str()).collect::<Vec<_>>(), ["New"]);
    // By install time, not the order the folder lists them in.
    for e in fs::read_dir(t.at("host/Libraries")).unwrap().flatten().filter(|e| e.file_name() != "shadownew") {
        open_folder(&e.path()).unwrap().set_modified(SystemTime::now() + Duration::from_secs(3600)).unwrap();
    }
    assert_eq!(opened(&mut t.device("host")), "Old");
    b.uninstall_library("shadownew").unwrap();
    assert_eq!(opened(&mut b), "Old", "with the newer library gone, the first copy is used");
}

/// A folder's files, by name.
fn names(folder: &Path) -> Vec<String> {
    let mut out: Vec<_> = fs::read_dir(folder).into_iter().flatten().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n != ".lock").collect();
    out.sort();
    out
}

// Samples and waveforms as content (#809): a Sound that names one of each goes with both, the waveform's own sample and the
// types that keep them, and plays on a device that had none of it; an archive with a damaged one is refused whole.
#[test]
fn samples_and_waveforms_go_with_what_uses_them() {
    let Some(t) = bench("content") else { return };
    for kind in ["sample", "waveform"] {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../types/{SAMPLE_TYPES}/{kind}.json"));
        put(&t.at(&format!("a/Types/{SAMPLE_TYPES}/{SAMPLE_TYPES}.{kind}.json")), fs::read(file).unwrap());
    }
    put(&t.at(&format!("a/assets/waveforms/{WAVE}.owf")), from_hex(WAVE_BYTES));
    put(&t.at("a/assets/samples/pack-000001.osp"), pack_file(PACK_PARTS));
    put(&t.at("a/assets/samples/pack-000002.osp"), pack_file(B_PARTS));
    let mut a = t.device("a");
    let part = synth_part(&mut a, "Bass", &t.fixture);
    a.save_part_as_sound(part, "Bass", false).unwrap();
    use_asset(&mut a, &[("", &format!("waveform:{WAVE}"), WAVE), ("", &format!("sample:{B}"), B)]);
    let sound = items(&mut a, "sound")[0].id.clone();
    let export = |s: &mut Session, id: &str, name: &str| s.export_library_item(id, &t.file(name), false, &ExportSigning::default());
    assert_eq!(export(&mut a, &sound, "Bass.olib").unwrap(), Vec::<String>::new(), "nothing left out");
    fs::remove_file(t.at("a/assets/samples/pack-000002.osp")).unwrap();
    assert_eq!(export(&mut a, &sound, "None.olib").unwrap_err(), format!("sample {B} is not installed"));

    // As the user's own and as a locked library; the second device's own export carries them on.
    let mut archive = t.file("Bass.olib");
    for (device, locked) in [("b", false), ("c", true)] {
        let mut s = t.device(device);
        let installed = install(&mut s, &archive, locked, true);
        assert!(installed.added == 1 && !installed.notes.iter().any(|n| n.contains("sample")), "{:?}", installed.notes);
        let assets = t.at(device).join("assets");
        assert_eq!(names(&assets.join("samples")), ["pack-000001.osp"], "both samples in one pack");
        assert!(fs::read(assets.join(format!("waveforms/{WAVE}.owf"))).unwrap() == from_hex(WAVE_BYTES));
        assert_eq!(names(&t.at(device).join("Types").join(SAMPLE_TYPES)).len(), 2, "with their types");
        let sound = items(&mut s, "sound")[0].id.clone();
        assert_eq!(export(&mut s, &sound, &format!("{device}.olib")).unwrap(), Vec::<String>::new());
        let again = install(&mut s, &archive, locked, false);
        assert_eq!((again.added, again.skipped), (0, 1));
        assert_eq!(fs::metadata(assets.join("samples/pack-000001.osp")).unwrap().len(), 4096 + 2 * 8192 + 4096, "each sample kept once");
        archive = t.file(&format!("{device}.olib"));
    }

    // The export's sample with one bit of its audio changed.
    let root = t.at("damaged");
    sound_with(&root, SAMPLE_TYPES);
    let mut damaged = pack_file(PACK_PARTS);
    damaged[8197] ^= 1;
    put(&root.join(format!("Items/{SAMPLE_TYPES}.sample/{A}.osp")), damaged);
    library_package(&t.at("Damaged.olib"), "org.example.damaged", "1", &root, &[("sound", "damaged", "Damaged")]);
    let mut d = t.device("d");
    let why = refusal(&mut d, &t.file("Damaged.olib"), true);
    assert!(why.contains(&format!("the sample {A}.osp is refused: it does not pass verification")), "{why}");
    assert!(d.libraries().unwrap().is_empty() && names(&t.at("d/assets/samples")).is_empty(), "nothing is kept");
}

/// A library's folder of one Sound, "damaged", with the item types `owner` declares.
fn sound_with(root: &Path, owner: &str) {
    sound(root, "damaged", "Damaged");
    let types = Path::new(env!("CARGO_MANIFEST_DIR")).join("../types").join(owner);
    for file in names(&types) {
        put(&root.join("Types").join(owner).join(&file), fs::read(types.join(&file)).unwrap());
    }
}

// RFC 0025 step 5, archives.cpp's device E: a plugin counted at its package's estimate; what will not fit is installed and
// said, and the library shows it before it is opened.
#[test]
fn what_does_not_fit_the_device_is_said() {
    let Some(t) = bench("unfit") else { return };
    t.packed();
    let version = manifest(&t.at("Set.olib")).plugins[0].version.clone();
    let build = t.build("build/Synth.clap", "");
    let folder = build.parent().unwrap();
    let digest = bundle_digest(&build).unwrap();
    let estimated = format!(
        r#""kind":"build","platform":"{}","builds":[{{"format":"clap","id":"{SYNTH}","version":"{version}","path":"Synth.clap","sha256":"{digest}","signatures":[],"estimate":{{"cpu":0.95,"memory":100663296}}}}]"#,
        platform()
    );
    let plugin = format!(r#"{{"format":"clap","id":"{SYNTH}","version":"{version}","name":"Synth"}}"#);
    package(&t.at("Estimated.olib"), "org.example.estimated", r#","release":"1","license":"MIT""#, &plugin, &[(folder, estimated)], None);

    let budget = |cpu| Budget { cpu, memory: 512 << 20, ..Budget::default() };
    let unfit = |s: &mut Session| s.library_query(&LibraryQuery::default()).unwrap().items.into_iter().map(|i| i.unfit).collect::<Vec<_>>();
    for (device, locked) in [("e", true), ("f", false)] {
        let mut e = t.device(device);
        e.set_budget(budget(0.9)).unwrap();
        install(&mut e, &t.file("Estimated.olib"), true, true);
        let notes = install(&mut e, &t.file("Set.olib"), locked, true).notes;
        for name in ["Set", "Bass"] {
            let said = format!("{name} does not fit this device: it needs 95% of the audio time where this device allows 90%");
            assert_eq!(notes.iter().filter(|n| n.starts_with(&said)).count(), 1, "{name}: {notes:?}");
        }
        let shown = unfit(&mut e);
        assert!(shown.len() == 2 && shown.iter().all(|u| u.starts_with("needs 95% of the audio time")), "{shown:?}");
        e.set_budget(budget(2.0)).unwrap();
        assert_eq!(unfit(&mut e), ["", ""], "on a device it fits, nothing is shown");
        e.set_budget(Budget::default()).unwrap();
        assert_eq!(unfit(&mut e), ["", ""], "nor without a budget");
    }
}

// ---- Setlists as library items (core/control/tests/setlists.cpp) ----

fn slot(id: &str, name: &str, color: &str, label: &str) -> Option<Slot> {
    Some(Slot { id: id.into(), name: name.into(), color: color.into(), label: label.into() })
}

fn of_type(s: &mut Session, kind: &str) -> Vec<LibraryItem> {
    s.library_query(&LibraryQuery { types: vec![kind.into()], ..LibraryQuery::default() }).unwrap().items.into_iter().map(|i| i.item).collect()
}

/// Device "a" with three Performances that use the plugin and a sample, the setlists Friday (two pages, an empty slot, labels, a
/// placeholder) and Sunday, and Friday exported as Friday.olib and the library as Library.olib. The IDs: bass, strings, extra, Friday, Sunday, and
/// the Sound the Performances' part is of (they carry it too).
fn setlists_on_a(t: &Bench) -> [String; 6] {
    let (sound, bass, _) = t.packed();
    let mut a = t.device("a");
    a.load_performance_from_library(&bass, false).unwrap();
    let strings = a.save_performance_to_library("Strings Pad", true).unwrap();
    let extra = a.save_performance_to_library("Extra", true).unwrap();
    let mut friday = Setlist { mode: "grid".into(), columns: 4, rows: 3, ..Setlist::default() };
    friday.info.name = "Friday".into();
    friday.info.tags = vec!["live".into()];
    friday.pages = vec![
        Page { name: "Set 1".into(), slots: vec![slot(&bass, "Set", "#e5484d", ""), None, slot(&strings, "Strings Pad", "", "Opener")] },
        Page { name: "Encore".into(), slots: vec![slot("", "Piano Ballad (CP80)", "", ""), slot(&bass, "Set", "", "Bass again")] },
    ];
    let friday_id = a.save_setlist(friday.clone()).unwrap();
    let mut sunday = Setlist::default();
    sunday.info.name = "Sunday".into();
    sunday.pages = vec![Page { name: "Page 1".into(), slots: vec![slot(&extra, "Extra", "", "")] }];
    let sunday_id = a.save_setlist(sunday).unwrap();
    let nothing = Vec::<String>::new();
    assert_eq!(a.export_library_item(&friday_id, &t.file("Friday.olib"), false, &ExportSigning::default()).unwrap(), nothing, "nothing left out of the setlist's export");
    a.export_library(&t.file("Library.olib"), "My Library!", std::slice::from_ref(&friday_id), &ExportSigning::default()).unwrap();
    [bass, strings, extra, friday_id, sunday_id, sound]
}

#[test]
fn a_setlist_is_saved_read_back_and_exported_with_its_performances() {
    let Some(t) = bench("setlist-export") else { return };
    let [bass, strings, extra, friday_id, _, sound] = setlists_on_a(&t);
    let mut a = t.device("a");
    let back = a.setlist(&friday_id).unwrap();
    assert_eq!((back.info.name.as_str(), back.info.tags.as_slice(), back.mode.as_str(), back.columns, back.rows, back.pages.len()), ("Friday", &["live".to_owned()][..], "grid", 4, 3, 2));
    assert_eq!(back.pages[0].slots, [slot(&bass, "Set", "#e5484d", ""), None, slot(&strings, "Strings Pad", "", "Opener")], "a setlist saved and read back as it was");
    assert_eq!(back.pages[1].slots, [slot("", "Piano Ballad (CP80)", "", ""), slot(&bass, "Set", "", "Bass again")]);
    let listed = of_type(&mut a, "oscairn.setlist");
    let folder = Path::new(&listed[0].path);
    assert!(listed.len() == 2 && listed[0].kind == "setlist" && !listed[0].revision.is_empty() && !listed[0].hash.is_empty(), "a library item with a revision and a content hash");
    assert!(folder.join("setlist.json").exists() && folder.parent().unwrap().file_name().unwrap() == "Setlists" && folder.extension().unwrap() == "osetlist", "in Setlists/");
    assert_eq!(of_type(&mut a, "oscairn.performance").len(), 3, "a query by type lists that type only");

    let mut again = back.clone();
    again.pages[0].name = "First set".into();
    assert_eq!(a.save_setlist(again.clone()).unwrap(), friday_id);
    let saved = a.setlist(&friday_id).unwrap();
    assert!(saved.pages[0].name == "First set" && saved.info.parent == back.info.revision, "saved over as its next revision, the one before as its parent");
    let mut bad = again.clone();
    bad.pages[0].slots[0] = slot(&bass, "Set", "red", "");
    assert!(a.save_setlist(bad).is_err(), "a slot's color that is not #rrggbb is refused");
    let mut bad = again.clone();
    bad.pages.clear();
    assert!(a.save_setlist(bad).is_err(), "a setlist with no page is refused");
    let mut bad = again.clone();
    bad.pages[0].slots.push(slot("", "", "", ""));
    assert!(a.save_setlist(bad).is_err(), "a placeholder with no name is refused");
    assert!(a.setlist(&bass).is_err(), "a Performance is not a setlist");
    assert!(a.audition_start(&friday_id, 0, &[]).is_err(), "a setlist is not auditioned");

    // The setlist, the Performances its slots name (each once, in order), the plugin.
    let packed = a.archive_contents(&t.file("Friday.olib")).unwrap();
    let ids: Vec<_> = packed.items.iter().map(|i| format!("{}:{}", i.kind, i.id)).collect();
    assert_eq!((packed.kind.as_str(), packed.id.as_str(), packed.name.as_str()), ("setlist", friday_id.as_str(), "Friday"));
    assert_eq!(
        ids,
        [format!("setlist:{friday_id}"), format!("performance:{bass}"), format!("performance:{strings}"), format!("sound:{sound}")],
        "the export holds the setlist and its two Performances, each once, and the Sound they are of"
    );
    assert_eq!(manifest(&t.at("Friday.olib")).plugins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [SYNTH], "and the plugin they use");

    // A slot whose Performance has left the library goes as a placeholder, and says so.
    let mut gone = again;
    gone.info.id.clear();
    gone.info.name = "Gone".into();
    gone.pages[0].slots.push(slot("0123456789abcdef", "Left", "", ""));
    let gone_id = a.save_setlist(gone).unwrap();
    let notes = a.export_library_item(&gone_id, &t.file("Gone.olib"), false, &ExportSigning::default()).unwrap();
    assert!(notes.len() == 1 && notes[0].contains("Left") && notes[0].contains("placeholder"), "a missing Performance is said: {notes:?}");
    let mut d = t.device("gone-reader");
    install(&mut d, &t.file("Gone.olib"), true, true);
    let listed = of_type(&mut d, "oscairn.setlist")[0].id.clone();
    let read = d.setlist(&listed).unwrap();
    assert_eq!(read.pages[0].slots.last().cloned().flatten(), slot("", "Left", "", ""), "and goes as a placeholder, so the archive reads");
    a.delete_library_item(&gone_id).unwrap();

    // The library exported with Friday only: every Performance, Friday, not Sunday.
    assert!(a.export_library(&t.file("None.olib"), "Mine", std::slice::from_ref(&bass), &ExportSigning::default()).is_err(), "a library export names setlists only");
    let lib = a.archive_contents(&t.file("Library.olib")).unwrap();
    let held: std::collections::BTreeSet<_> = lib.items.iter().map(|i| i.id.clone()).collect();
    assert_eq!((lib.kind.as_str(), lib.id.as_str(), lib.name.as_str()), ("package", "My-Library-", "My Library!"));
    assert_eq!(held, [bass, strings, extra, friday_id, sound].into_iter().collect(), "the chosen setlist, not the other, and every Performance");
}

#[test]
fn a_setlist_installs_with_its_slots_remapped_or_kept() {
    let Some(t) = bench("setlist-install") else { return };
    let [bass, strings, _, friday_id, _, _] = setlists_on_a(&t);
    let friday = t.file("Friday.olib");
    // Into the user's own storage: new IDs, the slots pointing at the copies.
    let mut b = t.device("b");
    let installed = install(&mut b, &friday, false, true);
    assert_eq!(installed.added, 4, "the setlist, its two Performances and their Sound installed");
    assert!(installed.notes.iter().all(|n| !n.contains("sample")), "no sample missing: {:?}", installed.notes);
    let (setlists, performances) = (of_type(&mut b, "oscairn.setlist"), of_type(&mut b, "oscairn.performance"));
    assert!(setlists.len() == 1 && setlists[0].id != friday_id && setlists[0].origin.item == friday_id, "the setlist copied under a new ID, recording where it came from");
    let copy = |name: &str| performances.iter().find(|p| p.name == name).unwrap().id.clone();
    let (copy_bass, copy_strings) = (copy("Set"), copy("Strings Pad"));
    assert!(copy_bass != bass && copy_strings != strings, "the Performances copied under new IDs");
    let s = b.setlist(&setlists[0].id).unwrap();
    assert_eq!(s.pages[0].slots, [slot(&copy_bass, "Set", "#e5484d", ""), None, slot(&copy_strings, "Strings Pad", "", "Opener")], "its slots point at the copies");
    assert_eq!(s.pages[1].slots, [slot("", "Piano Ballad (CP80)", "", ""), slot(&copy_bass, "Set", "", "Bass again")], "the placeholder and the label kept");
    let again = install(&mut b, &friday, false, true);
    assert_eq!((again.added, again.skipped), (0, 4), "installed again, nothing is copied twice");
    // Chosen alone, a setlist brings its Performances, and they the Sound they are made with (#55).
    let mut b2 = t.device("b2");
    let chosen = b2.install_archive(&friday, false, std::slice::from_ref(&friday_id), true, None).unwrap();
    assert_eq!((chosen.added, of_type(&mut b2, "oscairn.performance").len()), (4, 2), "a setlist chosen brings the Performances it names, and their Sound");

    // As a library, every ID kept.
    let mut c = t.device("c");
    let installed = install(&mut c, &friday, true, true);
    let s = c.setlist(&friday_id).unwrap();
    let item = c.library_query(&LibraryQuery { id: friday_id.clone(), ..LibraryQuery::default() }).unwrap().items;
    assert!(installed.added == 4 && item.len() == 1 && item[0].item.library == friday_id, "as a library: locked");
    assert!(s.pages[0].slots[0].as_ref().unwrap().id == bass && s.pages[0].slots[2].as_ref().unwrap().id == strings, "IDs kept, slots as they were");
    let own = install(&mut c, &friday, false, true);
    assert_eq!((own.added, own.skipped), (0, 4), "items already here as a library are not added twice");
    assert_ne!(c.save_setlist(s).unwrap(), friday_id, "saving a locked setlist makes the user's own copy");
    assert_eq!(c.setlist(&friday_id).unwrap().pages.len(), 2);

    // The library export installs as a library too.
    let mut e = t.device("lib");
    assert_eq!(install(&mut e, &t.file("Library.olib"), true, true).added, 5);
}

#[test]
fn a_setlist_written_by_hand_installs_only_when_it_holds_what_it_names() {
    let Some(t) = bench("setlist-hand") else { return };
    let root = t.at("hand");
    performance(&root, "1111111111111111", "Bass Split", "");
    let set = |slots: &str| {
        let document = format!(
            r#"{{"format":"oscairn.setlist","version":2,"info":{{"id":"7d0c5e2a9b13f4c8","name":"Hand","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null}},
 "display": {{"mode": "list", "columns": 4, "rows": 3}},
 "pages": [{{"name": "Set", "slots": [{slots}]}}]}}
"#
        );
        put(&root.join("Setlists/Hand.osetlist/setlist.json"), document);
    };
    let part = r#""kind":"library","id":"hand-made","version":"1","name":"Hand made","items":[{"kind":"setlist","id":"7d0c5e2a9b13f4c8","name":"Hand","path":"Setlists/Hand.osetlist"},{"kind":"performance","id":"1111111111111111","name":"Bass Split","path":"Performances/1111111111111111"}]"#;
    let bass = r#"{"id": "1111111111111111", "name": "Bass Split", "color": "", "label": ""}"#;
    set(&format!(r#"{bass}, null, {{"id": "", "name": "CP80", "color": "", "label": ""}}, {{"id": "feedfacefeedface", "name": "Missing", "color": "", "label": ""}}"#));
    package(&t.at("Missing.olib"), "hand-made", r#","release":"1""#, "", &[(&root, part.to_owned())], None);
    let mut d = t.device("d");
    let why = d.install_archive(&t.file("Missing.olib"), false, &[], true, None).err().map(|e| format!("{e:?}")).unwrap_or_default();
    assert!(why.contains("does not hold"), "{why}");
    assert!(of_type(&mut d, "oscairn.setlist").is_empty() && of_type(&mut d, "oscairn.performance").is_empty(), "a setlist naming a Performance the archive lacks is refused, leaving nothing");

    set(&format!(r#"{bass}, null, {{"id": "", "name": "CP80", "color": "", "label": "Placeholder"}}"#));
    package(&t.at("Hand.olib"), "hand-made", r#","release":"1""#, "", &[(&root, part.to_owned())], None);
    assert_eq!(install(&mut d, &t.file("Hand.olib"), false, true).added, 2, "a setlist written by hand, with a placeholder, installs");
    let (setlists, copies) = (of_type(&mut d, "oscairn.setlist"), of_type(&mut d, "oscairn.performance"));
    let s = d.setlist(&setlists[0].id).unwrap();
    assert_eq!(s.pages[0].slots, [slot(&copies[0].id, "Bass Split", "", ""), None, slot("", "CP80", "", "Placeholder")], "its slot points at the copy, the placeholder as written");
}

#[test]
fn a_version_1_setlist_file_is_converted_when_the_session_starts() {
    let Some(t) = bench("setlist-v1") else { return };
    put(
        &t.at("e/Setlists/Old.json"),
        r##"{"format":"oscairn.setlist","version":1,"name":"Old","display":{"mode":"grid","columns":2,"rows":1},"entries":[{"id":"aaaaaaaaaaaaaaaa","name":"One","color":"#e5484d"},{"id":"bbbbbbbbbbbbbbbb","name":"Two","color":""},{"id":"cccccccccccccccc","name":"Three","color":""}]}"##,
    );
    put(&t.at("e/Setlists/Broken.json"), "{not a setlist");
    let mut e = t.device("e");
    let setlists = of_type(&mut e, "oscairn.setlist");
    assert!(setlists.len() == 1 && setlists[0].name == "Old" && !t.at("e/Setlists/Old.json").exists(), "a version 1 setlist converted, its file removed");
    let s = e.setlist(&setlists[0].id).unwrap();
    assert_eq!((s.mode.as_str(), s.columns, s.rows, s.pages.len(), s.pages[0].name.as_str(), s.pages[0].slots.len()), ("grid", 2, 1, 2, "Page 1", 2));
    assert_eq!(s.pages[0].slots[0], slot("aaaaaaaaaaaaaaaa", "One", "#e5484d", ""));
    assert_eq!(s.pages[1].slots, [slot("cccccccccccccccc", "Three", "", "")], "a page per screen of its grid, each entry a slot");
    assert!(t.at("e/Setlists/Broken.json").exists(), "a file that cannot be read stays where it is");
}
