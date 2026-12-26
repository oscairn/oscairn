// SPDX-License-Identifier: AGPL-3.0-or-later
//! System updates on a device whose systems are folders (src/bundle.rs, #218, #219, #220): each case installs over a
//! running system and a filled data folder, and compares every name, byte, inode and time of both afterward.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_package::bundle::{compare, Device, KEEP_FREE};
use oscairn_package::signing::Key;
use oscairn_package::update;
use std::cmp::Ordering;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering as Atomic};

static N: AtomicU32 = AtomicU32::new(0);
const PROFILE: &str = "fantom-07";
const PROGRAMS: [&str; 4] = ["oscairn-fantom-boot", "oscairn-fantom-start", "oscairn-fantom-stop", "start-chroot.sh"];

struct Unit {
    root: PathBuf,
    device: Device,
    before: Vec<String>,
}

impl Drop for Unit {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn key(seed: u8) -> Key {
    Key::from_seed(&[seed; 32])
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn program(path: &Path) {
    put(path, "#!/bin/sh\n");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Every name under a folder with its bytes, inode and modification time: a rewrite or a replacement shows.
fn snapshot(dir: &Path, into: &mut Vec<String>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    for p in entries {
        let m = fs::symlink_metadata(&p).unwrap();
        let bytes = if m.is_file() { fs::read(&p).unwrap() } else { Vec::new() };
        into.push(format!("{} {} {}.{} {:?}", p.display(), m.ino(), m.mtime(), m.mtime_nsec(), bytes));
        if m.is_dir() {
            snapshot(&p, into);
        }
    }
}

impl Unit {
    /// A device running release 1.0.0, installed with this, its user's content in a folder outside it.
    fn new() -> Unit {
        let root = std::env::temp_dir().join(format!("oscairn-bundle-{}-{}", std::process::id(), N.fetch_add(1, Atomic::Relaxed)));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let base = root.join("home");
        for p in PROGRAMS {
            program(&base.join("oscairn-1.0.0").join(p));
        }
        put(&base.join("oscairn-1.0.0/etc/oscairn-release"), "1.0.0\n");
        fs::create_dir_all(base.join("oscairn-1.0.0/root/.local/share/oscairn")).unwrap();
        symlink("oscairn-1.0.0", base.join("oscairn-current")).unwrap();
        for (path, text) in [
            ("Performances/Gig/performance.json", "{}"),
            ("Libraries/l/item", "l"),
            ("Setlists/s.json", "s"),
            ("recordings/take.wav", "RIFF"),
            ("audio.json", "a"),
            ("trust.json", "t"),
        ] {
            put(&base.join("oscairn-data").join(path), text);
        }
        put(&base.join("oscairn-boot/data-folder"), &format!("{}\n", base.join("oscairn-data").display()));
        put(&base.join("oscairn-boot/update-keys/mine.pub"), &format!("{}\n", key(7).public_key()));
        put(&root.join("mounts"), "proc /proc proc rw 0 0\n");
        let device = Device { boot: base.join("oscairn-boot"), base, profile: PROFILE.into(), mounts: root.join("mounts"), free: |_| Some(u64::MAX) };
        let mut unit = Unit { root, device, before: Vec::new() };
        unit.before = unit.kept();
        unit
    }

    /// What no install may change: the running system, the link and the content.
    fn kept(&self) -> Vec<String> {
        let mut all = vec![fs::read_link(self.device.base.join("oscairn-current")).unwrap().display().to_string()];
        snapshot(&self.device.base.join("oscairn-1.0.0"), &mut all);
        snapshot(&self.device.base.join("oscairn-data"), &mut all);
        all
    }

    fn update(&self, release: &str) -> PathBuf {
        self.update_of(release, PROFILE, 7, "system", |_| ())
    }

    /// An update whose system is changed by `change` before it is packed.
    fn update_of(&self, release: &str, device: &str, seed: u8, name: &str, change: impl Fn(&Path)) -> PathBuf {
        let n = N.fetch_add(1, Atomic::Relaxed);
        let system = self.root.join(format!("system-{n}"));
        for p in PROGRAMS {
            program(&system.join(p));
        }
        put(&system.join("usr/bin/oscairn-engine"), &"engine ".repeat(10_000));
        put(&system.join("etc/default/oscairn-engine"), "OSCAIRN_HEADLESS=0\n");
        change(&system);
        let packed = self.root.join(format!("system-{n}.tar.gz"));
        assert!(Command::new("tar").arg("-czf").arg(&packed).arg("-C").arg(&system).arg(".").status().unwrap().success());
        let out = self.root.join(format!("drive/{n}.oupdate"));
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        update::write(&out, release, device, &[(name.to_owned(), packed)], &key(seed)).unwrap();
        out
    }

    fn note(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.device.boot.join(name)).ok()
    }

    fn homes(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.device.base).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// Refused for `why`, the running system and the content as they were, nothing left over and nothing to try next.
    fn refuses(&self, file: &Path, why: &str) {
        let e = self.device.install(file, false).expect_err(why).to_string();
        assert!(e.contains(why), "wanted {why:?}, got {e:?}");
        self.untouched(why);
    }

    fn untouched(&self, case: &str) {
        assert_eq!(self.kept(), self.before, "{case}");
        assert_eq!(self.homes(), ["oscairn-1.0.0", "oscairn-boot", "oscairn-current", "oscairn-data"], "{case}");
        assert_eq!(self.note("update-next"), None, "{case}");
    }
}

#[test]
fn an_update_goes_beside_the_running_system_and_is_tried_next() {
    let u = Unit::new();
    assert_eq!(u.device.install(&u.update("1.1.0"), false).unwrap(), "1.1.0");
    assert_eq!(u.kept(), u.before, "the running system, its link and the content");
    assert_eq!(u.homes(), ["oscairn-1.0.0", "oscairn-1.1.0", "oscairn-boot", "oscairn-current", "oscairn-data"]);
    assert_eq!(u.note("update-next").unwrap(), "oscairn-1.1.0\n");
    assert_eq!(u.device.release("oscairn-1.1.0").unwrap(), "1.1.0");
    assert_eq!(fs::metadata(u.device.base.join("oscairn-1.1.0/usr/bin/oscairn-engine")).unwrap().len(), 70_000);
    assert_eq!(u.device.status().unwrap(), "running oscairn-1.0.0 (release 1.0.0)\nnext power-on tries oscairn-1.1.0\n");
    // Another before it was tried takes its place.
    u.device.install(&u.update("1.2.0"), false).unwrap();
    assert_eq!(u.homes(), ["oscairn-1.0.0", "oscairn-1.2.0", "oscairn-boot", "oscairn-current", "oscairn-data"]);
    assert_eq!(u.note("update-next").unwrap(), "oscairn-1.2.0\n");
    assert_eq!(u.kept(), u.before);
}

#[test]
fn updates_that_are_not_for_this_device_are_refused_and_change_nothing() {
    let u = Unit::new();
    u.refuses(&u.update_of("1.1.0", PROFILE, 9, "system", |_| ()), "does not trust for updates");
    u.refuses(&u.update_of("1.1.0", "fantom-06", 7, "system", |_| ()), "for another device");
    u.refuses(&u.update_of("1.1.0", PROFILE, 7, "rootfs", |_| ()), "one file, `system`");
    u.refuses(&u.update("1.0.0"), "is the system that runs");
    u.refuses(&u.update("0.9.0"), "not newer than 1.0.0");
    // A signed release named so that its folder would be the content's, the boot folder's or the link.
    for name in ["data", "boot", "current"] {
        u.refuses(&u.update(name), "cannot be called");
    }
    u.refuses(&u.update_of("1.1.0", PROFILE, 7, "system", |s| fs::remove_file(s.join("oscairn-fantom-stop")).unwrap()), "no oscairn-fantom-stop");
    u.refuses(&u.update_of("1.1.0", PROFILE, 7, "system", |s| put(&s.join("root/.local/share/oscairn/trust.json"), "theirs")), "where the user's content goes");
    // Signed, but no archive: tar's refusal.
    let (junk, out) = (u.root.join("junk"), u.root.join("junk.oupdate"));
    fs::write(&junk, "no archive at all, but signed").unwrap();
    update::write(&out, "1.1.0", PROFILE, &[("system".into(), junk)], &key(7)).unwrap();
    u.refuses(&out, "does not unpack");
    u.refuses(&u.root.join("none.oupdate"), "none.oupdate");
    assert_eq!(u.device.install(&u.update("0.9.0"), true).unwrap(), "0.9.0", "--older");
}

#[test]
fn damaged_updates_never_panic_and_change_nothing() {
    let u = Unit::new();
    let bytes = fs::read(u.update("1.1.0")).unwrap();
    let bad = u.root.join("bad.oupdate");
    for cut in (0..bytes.len() - 2).step_by(bytes.len() / 60) {
        fs::write(&bad, &bytes[..cut]).unwrap();
        assert!(u.device.install(&bad, false).is_err(), "cut to {cut}");
    }
    for at in (0..bytes.len() - 22).step_by(bytes.len() / 60) {
        let mut b = bytes.clone();
        b[at] ^= 0x10;
        fs::write(&bad, &b).unwrap();
        // Some zip fields are read by nobody: then what was signed is installed, and nothing else.
        if let Ok(release) = u.device.install(&bad, false) {
            assert_eq!(release, "1.1.0", "byte {at}");
            fs::remove_dir_all(u.device.base.join("oscairn-1.1.0")).unwrap();
            fs::remove_file(u.device.boot.join("update-next")).unwrap();
        }
    }
    u.untouched("damaged updates");
}

#[test]
fn a_full_drive_refuses_before_and_while_unpacking() {
    let mut u = Unit::new();
    let file = u.update("1.1.0");
    u.device.free = |_| Some(KEEP_FREE);
    u.refuses(&file, "not enough space");
    // Room for the packed system but not for the unpacked one (its engine alone is 70,000 bytes).
    u.device.free = |_| Some(KEEP_FREE + 60_000);
    u.refuses(&file, "not enough space");
    // Not even room to write the packed one: its last four bytes, 0, say nothing unpacked needs any.
    let (zeros, out) = (u.root.join("zeros"), u.root.join("zeros.oupdate"));
    fs::write(&zeros, [0; 4096]).unwrap();
    update::write(&out, "1.1.0", PROFILE, &[("system".into(), zeros)], &key(7)).unwrap();
    u.device.free = |_| Some(KEEP_FREE + 100);
    u.refuses(&out, "not enough space");
    u.device.free = |_| None;
    u.refuses(&file, "cannot read the free space");
}

#[test]
fn content_inside_the_system_refuses_an_update() {
    let u = Unit::new();
    let file = u.update("1.1.0");
    fs::remove_file(u.device.boot.join("data-folder")).unwrap();
    u.refuses(&file, "move it out first");
    put(&u.device.boot.join("data-folder"), "/no/such/folder\n");
    u.refuses(&file, "/no/such/folder");
}

#[test]
fn one_install_at_a_time() {
    let u = Unit::new();
    let held = fs::File::create(u.device.boot.join("update.lock")).unwrap();
    held.lock().unwrap();
    u.refuses(&u.update("1.1.0"), "another update is being installed");
}

#[test]
fn a_running_system_that_is_not_beside_the_others_refuses() {
    let u = Unit::new();
    let (link, away) = (u.device.base.join("oscairn-current"), u.root.join("away/oscairn-1.0.0"));
    fs::create_dir_all(&away).unwrap();
    for to in [away.as_path(), Path::new("oscairn-data"), Path::new("none")] {
        fs::remove_file(&link).unwrap();
        symlink(to, &link).unwrap();
        assert!(u.device.install(&u.update("1.1.0"), false).unwrap_err().to_string().contains("oscairn-current"), "{}", to.display());
        assert_eq!(u.note("update-next"), None);
    }
}

#[test]
fn a_system_with_content_or_a_mount_in_it_is_never_deleted() {
    let u = Unit::new();
    let old = u.device.base.join("oscairn-0.9.0");
    program(&old.join("oscairn-fantom-start"));
    put(&u.device.boot.join("update-spare"), "oscairn-0.9.0\n");
    let file = u.update("1.1.0");
    let refuses = |why: &str| {
        let e = u.device.install(&file, false).expect_err(why).to_string();
        assert!(e.contains(why), "wanted {why:?}, got {e:?}");
        assert!(old.join("oscairn-fantom-start").exists() && u.kept() == u.before, "{why}");
    };
    fs::write(&u.device.mounts, format!("/dev/mmcblk3p2 {}/root/.local/share/oscairn ext4 rw 0 0\n", old.display())).unwrap();
    refuses("still mounted");
    fs::remove_file(&u.device.mounts).unwrap();
    refuses("mounts"); // unreadable: not taken for none
    fs::write(&u.device.mounts, "").unwrap();
    put(&old.join("root/.local/share/oscairn/Performances/Old/performance.json"), "{}");
    refuses("holds the user's content");
    fs::remove_dir_all(old.join("root")).unwrap();
    // The content's folder inside it.
    fs::create_dir_all(old.join("elsewhere")).unwrap();
    put(&u.device.boot.join("data-folder"), &old.join("elsewhere").display().to_string());
    refuses("holds the user's content");
    put(&u.device.boot.join("data-folder"), &u.device.base.join("oscairn-data").display().to_string());
    // A spare that is a link, the running system, or a name of something else: never followed.
    put(&u.device.boot.join("update-spare"), "oscairn-1.0.0\n");
    refuses("not a system that is out of use");
    put(&u.device.boot.join("update-spare"), "oscairn-link\n");
    symlink("oscairn-data", u.device.base.join("oscairn-link")).unwrap();
    refuses("not a system that is out of use");
    put(&u.device.boot.join("update-spare"), "oscairn-0.9.0\n");
    u.device.install(&file, false).unwrap();
    assert!(!old.exists(), "out of use and empty of content: gone");
    assert_eq!(u.kept(), u.before);
    put(&u.device.boot.join("update-spare"), "oscairn-data\n");
    u.device.install(&u.update("1.2.0"), false).unwrap();
    assert_eq!(u.kept(), u.before, "a note naming the content's folder deletes nothing");
}

#[test]
fn a_folder_no_update_made_is_not_replaced_and_a_cut_install_is_cleared() {
    let u = Unit::new();
    let by_hand = u.device.base.join("oscairn-1.1.0/file");
    put(&by_hand, "by hand");
    let e = u.device.install(&u.update("1.1.0"), false).unwrap_err().to_string();
    assert!(e.contains("no update put it there") && by_hand.exists(), "{e}");
    put(&u.device.base.join(".oscairn-update.unpacked/half"), "half");
    put(&u.device.base.join(".oscairn-update.packed"), "half");
    u.device.install(&u.update("1.2.0"), false).unwrap();
    assert!(!u.device.base.join("oscairn-1.2.0/half").exists());
    assert!(!u.homes().iter().any(|n| n.starts_with('.')), "{:?}", u.homes());
}

#[test]
fn the_previous_system_can_be_the_next_unless_it_failed() {
    let u = Unit::new();
    assert!(u.device.previous().is_err());
    program(&u.device.base.join("oscairn-0.9.0/oscairn-fantom-start"));
    put(&u.device.boot.join("update-spare"), "oscairn-0.9.0\n");
    put(&u.device.boot.join("update-result"), "failed oscairn-0.9.0: it did not start\n");
    assert!(u.device.previous().unwrap_err().to_string().contains("did not start"));
    put(&u.device.boot.join("update-result"), "ok oscairn-1.0.0\n");
    assert_eq!(u.device.previous().unwrap(), "oscairn-0.9.0");
    assert_eq!(u.note("update-next").unwrap(), "oscairn-0.9.0\n");
    assert_eq!(u.kept(), u.before);
}

#[test]
fn a_drive_gives_its_newest_update_and_says_why_not_the_others() {
    let u = Unit::new();
    let drive = u.root.join("drive");
    assert_eq!(u.device.find(std::slice::from_ref(&u.root)).unwrap().0, None);
    for release in ["1.1.0", "1.10.0", "1.9.0", "0.9.0"] {
        u.update(release);
    }
    u.update_of("9.0.0", PROFILE, 9, "system", |_| ());
    fs::write(drive.join("junk.oupdate"), "junk").unwrap();
    let (found, not) = u.device.find(&[u.root.join("none"), drive]).unwrap();
    assert_eq!(u.device.install(&found.unwrap().1, false).unwrap(), "1.10.0");
    assert_eq!(not.len(), 3, "{not:?}");
    assert_eq!(u.kept(), u.before);
}

/// A stand-in curl, serving `<root>/web`: its last argument is the address.
fn curl(u: &Unit) -> Vec<String> {
    let script = u.root.join("curl");
    fs::write(&script, "for a; do :; done\ncase \" $* \" in *' --proto =https '*) ;; *) exit 9 ;; esac\nexec cat \"$(dirname \"$0\")/web/${a##*/}\"\n")
        .unwrap();
    vec!["sh".into(), script.display().to_string()]
}

#[test]
fn an_update_is_downloaded_only_when_newer_and_checked_as_any_other() {
    let mut u = Unit::new();
    let (curl, web, url) = (curl(&u), u.root.join("web"), "https://example.org/latest");
    let publish = |release: &str, file: &Path| {
        put(&web.join("oscairn-fantom-07.release"), &format!("{release}\n"));
        fs::copy(file, web.join("oscairn-fantom-07.oupdate")).unwrap();
    };
    assert!(u.device.published(url, &curl).unwrap_err().to_string().contains("cannot download"), "nothing published");
    publish("1.0.0", &u.update("1.0.0"));
    assert_eq!(u.device.published(url, &curl).unwrap(), None);
    publish("1.1.0", &u.update("1.1.0"));
    assert_eq!(u.device.published(url, &curl).unwrap().unwrap(), "1.1.0");
    for bad in ["", "../1.1.0", &"1".repeat(100_000)] {
        put(&web.join("oscairn-fantom-07.release"), bad);
        assert!(u.device.published(url, &curl).is_err(), "{bad:.20}");
    }
    assert!(u.device.published("http://example.org", &curl).unwrap_err().to_string().contains("not an https address"));
    // A page that says there is a newer one, over an old signed update, or over one signed by another.
    publish("9.0.0", &u.update("0.9.0"));
    assert!(u.device.download(url, &curl).unwrap_err().to_string().contains("not newer"));
    publish("9.0.0", &u.update_of("9.0.0", PROFILE, 9, "system", |_| ()));
    assert!(u.device.download(url, &curl).unwrap_err().to_string().contains("does not trust"));
    publish("1.1.0", &u.update("1.1.0"));
    u.device.free = |_| Some(KEEP_FREE + 100);
    assert!(u.device.download(url, &curl).unwrap_err().to_string().contains("larger than there is room for"));
    u.device.free = |_| Some(u64::MAX);
    u.untouched("refused downloads");
    assert_eq!(u.device.download(url, &curl).unwrap(), "1.1.0");
    assert_eq!(u.note("update-next").unwrap(), "oscairn-1.1.0\n");
    assert_eq!(u.kept(), u.before);
    assert!(!u.homes().iter().any(|n| n.starts_with('.')), "{:?}", u.homes());
}

#[test]
fn releases_are_ordered_as_semantic_versions() {
    for (a, b) in [
        ("1.9.0", "1.10.0"),
        ("0.1.0-alpha.1", "0.1.0"),
        ("0.1.0-alpha.2", "0.1.0-alpha.10"),
        ("0.1.0-alpha.1", "0.1.0-beta"),
        ("0.1.0-1", "0.1.0-alpha"),
        ("0.1.0-alpha", "0.1.0-alpha.1"),
        ("1.0.0", "1.0.1-rc.1"),
    ] {
        assert_eq!(compare(a, b), Some(Ordering::Less), "{a} {b}");
        assert_eq!(compare(b, a), Some(Ordering::Greater), "{b} {a}");
    }
    assert_eq!(compare("1.0", "1.0.0"), Some(Ordering::Equal));
    assert_eq!(compare("6a6825ce", "1.0.0"), None);
}

#[test]
fn the_tool_installs_and_says_what_is_next() {
    let u = Unit::new();
    let run = |args: &[&str]| {
        let place = ["--device", PROFILE, "--base", u.device.base.to_str().unwrap(), "--boot", u.device.boot.to_str().unwrap()];
        let out = Command::new(env!("CARGO_BIN_EXE_oscairn-update")).args(place).args(args).output().unwrap();
        (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap())
    };
    assert_eq!(run(&["status"]), (0, "running oscairn-1.0.0 (release 1.0.0)\n".into()));
    assert_eq!(run(&["install"]).0, 2);
    let (code, said) = run(&["install", u.update_of("1.1.0", PROFILE, 9, "system", |_| ()).to_str().unwrap()]);
    assert!(code == 1 && said.starts_with("oscairn-update: ") && said.contains("does not trust"), "{said}");
    u.untouched("the tool's refusal");
}

/// What Settings' Update page reads: one line whatever happens, what was found, and the status after it. The page looks
/// before it installs, so looking changes nothing at all.
#[test]
fn the_tool_answers_a_screen_in_json() {
    let u = Unit::new();
    let run = |args: &[&str]| {
        let place = ["--json", "--device", PROFILE, "--base", u.device.base.to_str().unwrap(), "--boot", u.device.boot.to_str().unwrap()];
        let out = Command::new(env!("CARGO_BIN_EXE_oscairn-update")).args(place).args(args).output().unwrap();
        let line = String::from_utf8(out.stdout).unwrap();
        assert_eq!(line.matches('\n').count(), 1, "{line}");
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    let drive = u.root.join("drive");
    let all = |v: &serde_json::Value| ["did", "error", "available", "running", "next", "previous", "failed", "blocked"].map(|k| v[k].as_str().unwrap().to_owned());
    assert_eq!(all(&run(&["status"])), ["status", "", "", "1.0.0", "", "", "", ""]);
    assert_eq!(run(&["look"])["error"], "no USB drive is mounted");
    u.update("1.1.0");
    u.update_of("9.0.0", PROFILE, 9, "system", |_| ());
    let looked = run(&["look", drive.to_str().unwrap()]);
    assert_eq!(all(&looked), ["look", "", "1.1.0", "1.0.0", "", "", "", ""]);
    assert!(looked["skipped"].as_array().unwrap().len() == 1 && looked["skipped"][0].as_str().unwrap().contains("does not trust"), "{looked}");
    u.untouched("looking at a drive");
    // Content still inside the system: said before anything is tried.
    let named = u.note("data-folder").unwrap();
    fs::remove_file(u.device.boot.join("data-folder")).unwrap();
    assert!(run(&["status"])["blocked"].as_str().unwrap().contains("content is inside the system"));
    put(&u.device.boot.join("data-folder"), &named);

    program(&u.device.base.join("oscairn-0.9.0/oscairn-fantom-start"));
    put(&u.device.base.join("oscairn-0.9.0/etc/oscairn-release"), "0.9.0\n");
    put(&u.device.boot.join("update-spare"), "oscairn-0.9.0\n");
    put(&u.device.boot.join("update-result"), "ok oscairn-1.0.0\n");
    assert_eq!(run(&["status"])["previous"], "0.9.0");
    put(&u.device.boot.join("update-result"), "failed oscairn-0.9.0: it did not start\n");
    let failed = run(&["status"]);
    assert_eq!((failed["previous"].as_str().unwrap(), failed["failed"].as_str().unwrap()), ("", "0.9.0: it did not start"));
    // (Without a spare: the tool reads the real /proc/mounts before it deletes one.)
    fs::remove_file(u.device.boot.join("update-spare")).unwrap();
    assert_eq!(all(&run(&["usb", drive.to_str().unwrap()])), ["usb", "", "", "1.0.0", "1.1.0", "", "", ""]);
    assert_eq!(u.kept(), u.before);
}
