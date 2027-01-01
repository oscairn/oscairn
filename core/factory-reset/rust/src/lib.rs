// SPDX-License-Identifier: AGPL-3.0-or-later
//! Factory reset (RFC 0038, "Factory reset"): `system.reset` leaves a file in the data folder saying what was asked, and
//! the engine does it at its next start, before it opens the library, the settings or a device. Nothing is removed under
//! a running engine, it can be taken back until then, and one cut short by a power loss starts over, as the file goes last.
//!
//! Only Oscairn's own two folders are ever touched, the data folder and the configuration folder (one and the same on
//! macOS and Windows). Links in them are removed, never followed.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The settings and what Oscairn remembers by itself; the user's items, samples, takes, packages, apps, keys and trust stay.
    Settings,
    /// Everything in both folders.
    Everything,
}

impl Mode {
    pub fn parse(word: &str) -> Option<Mode> {
        match word {
            "settings" => Some(Mode::Settings),
            "everything" => Some(Mode::Everything),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Mode::Settings => "settings",
            Mode::Everything => "everything",
        }
    }
}

/// The file in the data folder that asks for a reset: a mode's word.
const REQUEST: &str = "factory-reset";

/// What a settings reset removes, in whichever of the two folders has it. A new setting's file belongs here. Not here:
/// what the user made or installed (the themes too), and repositories.json and trust.json, which installed packages update by.
const SETTINGS: [&str; 28] = [
    // The UI's (ui/src/settings.rs, settings_look.rs, windows.rs, apps/mod.rs, shell/home_glue.rs, apps/host.rs, which measures apps).
    "app-memory.json",
    "appearance.txt",
    "apps.json",
    "control-popup.txt",
    "home.json",
    "keyboard.txt",
    "library-view.txt",
    "on-screen-keyboard.txt",
    "routing-view.txt",
    "start.txt",
    "tab-placement.txt",
    "tempo-change.txt",
    "top-bar.json",
    "windows.json",
    // The engine host's (hosts/audio, hosts/common): the controllers' older file too, else it would be read again.
    "audio.json",
    "capture",
    "controller-profiles.json",
    "controllers.json",
    // The control layer's: the Performance last open, and the plugin costs measured here (measured again as they play).
    "capture-buffer",
    "keep-tempo",
    "library/last.json",
    "link.json",
    "measurements.json",
    "output-mirrors.json",
    "output-mode.json",
    "scene-select",
    "usb-level",
    "usb-output-channel",
];

/// The reset asked for and not done yet. A file that says anything else asks for nothing.
pub fn pending(data: &Path) -> Option<Mode> {
    let file = data.join(REQUEST);
    if std::fs::metadata(&file).ok()?.len() > 64 {
        return None;
    }
    Mode::parse(std::fs::read_to_string(file).ok()?.trim())
}

/// Asks for a reset at the next start, or takes the one asked for back (None). On the disk when it returns: the power may
/// be turned off next.
pub fn request(data: &Path, mode: Option<Mode>) -> Result<(), String> {
    let file = data.join(REQUEST);
    let done = match mode {
        None => gone(std::fs::remove_file(&file)),
        Some(mode) => {
            let part = data.join(format!(".{REQUEST}.tmp"));
            std::fs::create_dir_all(data)
                .and_then(|()| std::fs::File::create(&part))
                .and_then(|mut f| f.write_all(mode.word().as_bytes()).and_then(|()| f.sync_all()))
                .and_then(|()| std::fs::rename(&part, &file))
        }
    };
    done.map_err(|_| format!("cannot write {}", file.display()))?;
    sync(data);
    Ok(())
}

/// Removes the settings in `folder`, files alone; what could not be removed, each with why.
pub fn clear_settings(folder: &Path) -> Vec<String> {
    SETTINGS.iter().map(|name| folder.join(name)).filter_map(|file| gone(std::fs::remove_file(&file)).err().map(|e| format!("{}: {e}", file.display()))).collect()
}

/// Does the reset asked for, if any, and says so: what it was, and what could not be removed. Called before anything in
/// the folders is open. Tried once: what cannot be removed is not tried at every start, when there may be new work.
pub fn apply(data: &Path, config: &Path) -> Option<(Mode, Vec<String>)> {
    let mode = pending(data)?;
    let mut left = Vec::new();
    for folder in [config, data] {
        if folder.as_os_str().is_empty() || !folder.is_dir() {
            continue;
        }
        match mode {
            Mode::Settings => left.extend(clear_settings(folder)),
            Mode::Everything => match own(folder) {
                Ok(folder) => left.extend(clear(&folder)),
                Err(why) => left.push(why),
            },
        }
        sync(folder);
    }
    left.extend(remove(&data.join(REQUEST)).err());
    sync(data);
    if mode == Mode::Everything {
        // After the request is gone: storage that hangs on it must not do so at every start.
        left.extend([config, data].into_iter().filter(|folder| own_partition(folder)).filter_map(|folder| discard("fstrim", folder).err()));
    }
    Some((mode, left))
}

/// `folder` as a folder that can be Oscairn's alone: never the root, the user's home or a folder above it, which
/// OSCAIRN_DATA_HOME or OSCAIRN_CONFIG_HOME could name.
fn own(folder: &Path) -> Result<PathBuf, String> {
    let homes: Vec<PathBuf> = ["HOME", "USERPROFILE"].iter().filter_map(std::env::var_os).filter(|h| !h.is_empty()).map(PathBuf::from).collect();
    own_beside(folder, &homes)
}

fn own_beside(folder: &Path, homes: &[PathBuf]) -> Result<PathBuf, String> {
    let real = folder.canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?;
    if real.parent().is_none() || homes.iter().filter_map(|h| h.canonicalize().ok()).any(|h| h.starts_with(&real)) {
        return Err(format!("{} is not a folder of Oscairn's own, so it was not erased", folder.display()));
    }
    Ok(real)
}

/// Everything in `folder` but the request, which goes last.
fn clear(folder: &Path) -> Vec<String> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) => return vec![format!("{}: {e}", folder.display())],
    };
    entries.flatten().filter(|e| e.file_name() != REQUEST).filter_map(|e| remove(&e.path()).err()).collect()
}

/// `folder` is where a file system is mounted, one of Oscairn's own (RFC 0028's data partition): nothing else is on it.
fn own_partition(folder: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let device = |f: &Path| std::fs::metadata(f).ok().map(|m| m.dev());
        folder.canonicalize().ok().is_some_and(|f| f.parent().is_some_and(|p| device(&f).is_some() && device(&f) != device(p)))
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        false
    }
}

/// Tells the storage that the partition's free blocks hold nothing (`fstrim`, in the images' BusyBox): the erased files'
/// contents are no longer read back from it. Not a secure erase: what the chips keep is the storage's (RFC 0038).
fn discard(fstrim: &str, folder: &Path) -> Result<(), String> {
    let why = match std::process::Command::new(fstrim).arg(folder).output() {
        Ok(done) if done.status.success() => return Ok(()),
        Ok(done) => String::from_utf8_lossy(&done.stderr).trim().to_string(),
        Err(e) => e.to_string(),
    };
    Err(format!("{}: the erased files' blocks, not discarded: {why}", folder.display()))
}

/// A file, a folder with all in it, or a link (not what it names); one not there is removed already.
fn remove(path: &Path) -> Result<(), String> {
    let removed = std::fs::symlink_metadata(path).and_then(|m| if m.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) });
    gone(removed).map_err(|e| format!("{}: {e}", path.display()))
}

fn gone(removed: std::io::Result<()>) -> std::io::Result<()> {
    match removed {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// The folder's entries on the disk (RFC 0037); Windows has none to flush.
fn sync(folder: &Path) {
    if !cfg!(windows) {
        let _ = std::fs::File::open(folder).and_then(|d| d.sync_all());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// What the user made, installed or was given: a settings reset keeps each.
    const KEPT: [&str; 23] = [
        "Performances/Gig.operf/performance.json",
        "Sounds/Pad.osound/sound.json",
        "Setlists/Friday.osetlist/setlist.json",
        "Models/B.omodel/model.json", // a folder a package's item type names
        "Libraries/org.example.lib/library.json",
        "AssetLibraries/org.example.lib/1.0.0/a.wav",
        "assets/libraries.tsv",
        "assets/samples/a.wav",
        "library/index.sqlite",
        "library/user.json",
        "recordings/Take 1/take.json",
        "take-number",
        "Plugins/clap/org.example.synth@1.0.0/plugin.json",
        "Apps/org.example.app@1.0.0/installed.json",
        "AppData/oscairn.setlist/state.json",
        "modular/Mine.json",
        "packages.json",
        "preinstalled.json",
        "repositories.json",
        "restored-packages.json",
        "trust.json",
        "Keys/stage.key",
        "themes/mine/theme.json",
    ];

    /// A device as the FANTOM is: the vendor's files and the SSH keys beside the bundle that holds Oscairn's folders.
    struct Device(PathBuf);
    impl Device {
        fn new(name: &str) -> Device {
            let root = std::env::temp_dir().join(format!("oscairn-reset-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let d = Device(root);
            for f in ["home/root/go.sh", "home/root/mi078", "home/root/.ssh/authorized_keys", "home/root/oscairn-boot/boot.log", "home/VENDOR/ADJUST/unit.adj", "etc/ssh/sshd_config"] {
                d.put(&d.0.join(f));
            }
            for f in ["root/.ssh/id", "root/.local/share/other/notes.txt", "root/.config/other.conf", "var/oscairn/log/engine.log", "usr/bin/oscairn-engine"] {
                d.put(&d.bundle().join(f));
            }
            for f in KEPT {
                d.put(&(if f.starts_with("themes/") { d.config() } else { d.data() }).join(f));
            }
            for f in SETTINGS {
                d.put(&d.data().join(f));
                d.put(&d.config().join(f));
            }
            d
        }
        fn bundle(&self) -> PathBuf {
            self.0.join("home/root/oscairn-1")
        }
        fn data(&self) -> PathBuf {
            self.bundle().join("root/.local/share/oscairn")
        }
        fn config(&self) -> PathBuf {
            self.bundle().join("root/.config/Oscairn")
        }
        fn put(&self, file: &Path) {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, file.to_string_lossy().as_bytes()).unwrap();
        }
        /// Every file and link on the device, with what it holds.
        fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
                for e in std::fs::read_dir(dir).unwrap().flatten() {
                    match e.file_type().unwrap() {
                        t if t.is_dir() => walk(&e.path(), out),
                        t if t.is_symlink() => drop(out.insert(e.path(), b"link".to_vec())),
                        _ => drop(out.insert(e.path(), std::fs::read(e.path()).unwrap())),
                    }
                }
            }
            let mut out = BTreeMap::new();
            walk(&self.0, &mut out);
            out
        }
    }
    impl Drop for Device {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_settings_reset_removes_the_settings_and_nothing_else() {
        let d = Device::new("settings");
        let mut expected = d.files();
        for f in SETTINGS {
            assert!(expected.remove(&d.data().join(f)).is_some() && expected.remove(&d.config().join(f)).is_some(), "{f} was there");
        }
        request(&d.data(), Some(Mode::Settings)).unwrap();
        assert_eq!(apply(&d.data(), &d.config()), Some((Mode::Settings, vec![])));
        assert_eq!(d.files(), expected);
    }

    // The list against the code that keeps the settings: each name is still one it uses, and each file the UI's settings
    // read is on the list, so a new or renamed one fails here.
    #[test]
    fn the_settings_are_those_the_code_keeps() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let read = |f: &str| std::fs::read_to_string(root.join(f)).unwrap();
        let ui = read("ui/src/settings.rs");
        let code: String = ["ui/src/settings_look.rs", "ui/src/windows.rs", "ui/src/apps/mod.rs", "ui/src/apps/host.rs", "ui/src/shell/home_glue.rs", "hosts/audio/rust/src/audio_host/devices.rs", "hosts/audio/rust/src/controller_ports.rs", "hosts/common/rust/src/session_setup.rs",
            "core/control/rust/src/session/assignments.rs", "core/control/rust/src/session/recording.rs", "core/control/rust/src/session/performance.rs", "core/control/rust/src/session/performance/prepare.rs", "core/control/rust/src/session/budget.rs", "core/control/rust/src/session/link.rs"]
            .iter().map(|f| read(f)).collect::<String>() + &ui;
        for name in SETTINGS {
            let file = name.rsplit('/').next().unwrap();
            assert!(code.contains(&format!("\"{file}\"")), "{name} is no setting any more");
        }
        let kept: Vec<&str> = ui.split("read(\"").skip(1).filter_map(|s| s.split('"').next()).collect();
        assert!(kept.len() >= 8, "{kept:?}");
        for file in kept {
            assert!(SETTINGS.contains(&file), "{file} is a setting the reset leaves");
        }
    }

    // OSCAIRN_DATA_HOME naming a folder of the user's: one there that has a setting's name is no setting.
    #[test]
    fn a_settings_reset_removes_no_folder() {
        let d = Device::new("folder");
        let file = d.config().join("capture");
        std::fs::remove_file(&file).unwrap();
        d.put(&file.join("holiday.mov"));
        request(&d.data(), Some(Mode::Settings)).unwrap();
        let (_, left) = apply(&d.data(), &d.config()).unwrap();
        assert!(left.len() == 1 && left[0].contains("capture"), "{left:?}");
        assert!(file.join("holiday.mov").is_file());
    }

    #[test]
    fn erase_everything_empties_both_folders_and_touches_nothing_outside_them() {
        let d = Device::new("everything");
        let mut expected = d.files();
        expected.retain(|f, _| !f.starts_with(d.data()) && !f.starts_with(d.config()));
        assert!(expected.len() == 11, "the vendor's files, the keys and the bundle's: {}", expected.len());
        request(&d.data(), Some(Mode::Everything)).unwrap();
        assert_eq!(apply(&d.data(), &d.config()), Some((Mode::Everything, vec![])));
        assert_eq!(d.files(), expected);
        assert_eq!(std::fs::read_dir(d.data()).unwrap().count() + std::fs::read_dir(d.config()).unwrap().count(), 0, "no empty folder is left either");
    }

    #[cfg(unix)]
    #[test]
    fn links_go_and_what_they_name_stays() {
        use std::os::unix::fs::symlink;
        for mode in [Mode::Settings, Mode::Everything] {
            let d = Device::new(&format!("links-{}", mode.word()));
            let root = d.0.join("home/root");
            symlink(root.join(".ssh"), d.data().join("Performances/keys")).unwrap();
            symlink(d.0.join("home/VENDOR"), d.data().join("vendor")).unwrap();
            std::fs::remove_file(d.data().join("audio.json")).unwrap();
            symlink(root.join("go.sh"), d.data().join("audio.json")).unwrap();
            std::fs::remove_file(d.data().join("controllers.json")).unwrap();
            symlink(root.join("not there"), d.data().join("controllers.json")).unwrap();
            let outside = |d: &Device| d.files().into_iter().filter(|(f, _)| !f.starts_with(d.data()) && !f.starts_with(d.config())).collect::<Vec<_>>();
            let before = outside(&d);
            request(&d.data(), Some(mode)).unwrap();
            assert_eq!(apply(&d.data(), &d.config()), Some((mode, vec![])));
            assert_eq!(outside(&d), before);
            for link in ["audio.json", "controllers.json"] {
                assert!(std::fs::symlink_metadata(d.data().join(link)).is_err(), "the link itself is gone: {link}");
            }
        }
    }

    // OSCAIRN_DATA_HOME naming the user's home, or a folder above it: nothing in it is erased.
    #[test]
    fn a_folder_that_holds_the_home_is_never_erased() {
        let d = Device::new("home");
        let home = d.bundle().join("root");
        for wrong in [home.clone(), d.bundle(), d.0.clone(), PathBuf::from("/")] {
            assert!(own_beside(&wrong, std::slice::from_ref(&home)).is_err(), "{}", wrong.display());
        }
        assert!(own_beside(&d.data(), std::slice::from_ref(&home)).is_ok() && own_beside(&d.config(), &[home]).is_ok());
        // The whole way, with this process's own home: only its name is read.
        #[allow(deprecated)]
        let mine = std::env::home_dir().unwrap();
        assert!(own(&mine).is_err() && own(mine.parent().unwrap()).is_err());
    }

    #[test]
    fn only_a_request_resets_and_only_once() {
        let d = Device::new("asked");
        let all = d.files();
        assert_eq!((pending(&d.data()), apply(&d.data(), &d.config())), (None, None));
        // Taken back.
        request(&d.data(), Some(Mode::Everything)).unwrap();
        assert_eq!(pending(&d.data()), Some(Mode::Everything));
        request(&d.data(), Some(Mode::Settings)).unwrap();
        assert_eq!(pending(&d.data()), Some(Mode::Settings), "the last one asked for");
        request(&d.data(), None).unwrap();
        request(&d.data(), None).unwrap();
        assert_eq!((pending(&d.data()), apply(&d.data(), &d.config())), (None, None));
        assert_eq!(d.files(), all);
        // A file that says something else asks for nothing.
        for odd in ["", "all", "everything else", &"everything".repeat(100)] {
            std::fs::write(d.data().join(REQUEST), odd).unwrap();
            assert_eq!(apply(&d.data(), &d.config()), None, "{odd:?}");
        }
        assert!(d.data().join("Performances").is_dir());
        // Done once: what is made after it stays at the start after that.
        request(&d.data(), Some(Mode::Everything)).unwrap();
        assert!(apply(&d.data(), &d.config()).is_some());
        d.put(&d.data().join("Performances/New.operf/performance.json"));
        assert_eq!(apply(&d.data(), &d.config()), None);
        assert!(d.data().join("Performances/New.operf/performance.json").is_file());
    }

    // Only a partition of Oscairn's own is discarded: on a folder of a shared one (a desktop's, the FANTOM's bundle) that
    // would be the whole system's. What the storage refuses is said.
    #[cfg(unix)]
    #[test]
    fn a_partition_of_its_own_is_told_from_a_folder() {
        let d = Device::new("partition");
        assert!(own_partition(Path::new("/dev")), "mounted on Linux and macOS alike");
        assert!(!own_partition(&d.data()) && !own_partition(Path::new("/")) && !own_partition(&d.0.join("none")));
        std::os::unix::fs::symlink("/", d.0.join("link")).unwrap();
        assert!(!own_partition(&d.0.join("link")), "the link's target is the system's");
        assert_eq!(discard("true", &d.data()), Ok(()));
        assert!(discard("false", &d.data()).unwrap_err().contains("not discarded"));
        assert!(discard("no-such-fstrim", &d.data()).is_err());
    }

    // The power cut in the middle: the request is the last to go, so the next start finishes it.
    #[test]
    fn the_request_is_not_part_of_what_is_cleared() {
        let d = Device::new("cut");
        request(&d.data(), Some(Mode::Everything)).unwrap();
        assert_eq!(clear(&d.data()), Vec::<String>::new());
        assert_eq!(pending(&d.data()), Some(Mode::Everything), "still asked for after all else is gone");
        assert!(!SETTINGS.contains(&REQUEST));
        assert_eq!(apply(&d.data(), &d.config()), Some((Mode::Everything, vec![])));
        assert_eq!(pending(&d.data()), None);
    }

    #[cfg(unix)]
    #[test]
    fn what_cannot_be_removed_is_named_and_not_tried_at_every_start() {
        use std::os::unix::fs::PermissionsExt;
        let d = Device::new("stuck");
        let stuck = d.data().join("Performances");
        let mode = |m| std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o500);
        if std::fs::File::create(stuck.join("probe")).is_ok() {
            return; // root removes it anyway
        }
        request(&d.data(), Some(Mode::Everything)).unwrap();
        let done = apply(&d.data(), &d.config());
        mode(0o700);
        let Some((Mode::Everything, left)) = done else { panic!("{done:?}") };
        assert!(left.len() == 1 && left[0].contains("Performances"), "{left:?}");
        assert!(!d.data().join("Sounds").exists(), "the rest is erased");
        assert_eq!(pending(&d.data()), None);
    }
}
