// SPDX-License-Identifier: AGPL-3.0-or-later
//! The file chooser (ui/LIBRARY-APP.md D3): the JUCE `FileChooser` the Library uses to pick an archive to install, a
//! name and place for an export, a folder to index in place and a plugin build. The Rust shell has no native
//! dialog, and the files are this device's own, so it is a list of the folder's folders and files over the local
//! file system (`std::fs`; no engine request): Up, then folders (a press goes into one) and files (a press
//! chooses one); to choose a folder there is a row for the folder shown; to save, a name row and a row that saves here.
//! In every folder a row for each USB drive goes straight to it.

use super::*;
use std::path::{Path, PathBuf};

/// What is being chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    /// A file with the extension.
    File,
    /// A name, in the folder shown, with the extension.
    Save,
    /// The folder shown.
    Folder,
    /// A file or a bundle (a folder) with the extension, as a plugin build is.
    Build,
}

/// What the chosen path is for.
#[derive(Clone, Debug, PartialEq)]
pub enum After {
    /// An archive to install.
    Install,
    /// An item exported to the file: its ID.
    ExportItem(String),
    /// The library exported: its name and the setlists it takes.
    ExportLibrary(String, Vec<String>),
    /// A folder to index in place.
    Folder,
    /// A build of an installed plugin for another platform: the plugin and the platform come after.
    Build(Box<super::libraries::PluginRef>),
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    name: String,
    folder: bool,
    size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Files {
    pub dir: PathBuf,
    pub want: Want,
    /// The extension files carry, without the dot ("olib", "clap").
    pub ext: &'static str,
    /// What the file is called, when it is saved.
    pub name: String,
    pub after: After,
    /// What this was opened to say: "Install an archive".
    pub title: String,
    /// The USB drives plugged in when the folder was read.
    drives: Vec<PathBuf>,
    entries: Vec<Entry>,
    /// Why the folder could not be read.
    error: String,
}

/// Where a chooser starts: the user's Documents folder, else the home folder, else the root.
pub fn start_dir(music: bool) -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    start_dir_at(&home, music)
}

/// The chooser's default folder under a given home: its Documents (Music for a music folder) if that exists, else the
/// home folder if it exists, else the root. `start_dir` is this with the process HOME; taking the home here keeps
/// that function testable without mutating a process-wide variable.
fn start_dir_at(home: &Path, music: bool) -> PathBuf {
    let wanted = home.join(if music { "Music" } else { "Documents" });
    if wanted.is_dir() {
        wanted
    } else if home.is_dir() {
        home.to_path_buf()
    } else {
        PathBuf::from("/")
    }
}

/// The USB drives in Linux's mount table (/proc/mounts): the disks (/dev/sd*, so never the FANTOM's own mmcblk
/// partitions) mounted where a desktop or a device mounts what is plugged in; Roland's FANTOM-0 uses /run/media/sda1.
#[cfg(any(target_os = "linux", test))]
fn mounted_drives(mounts: &str) -> Vec<PathBuf> {
    let mut drives: Vec<PathBuf> = mounts
        .lines()
        .filter_map(|l| {
            let mut fields = l.split(' ');
            let (device, at) = (fields.next()?, PathBuf::from(unescape(fields.next()?)));
            (device.starts_with("/dev/sd") && ["/media", "/run/media", "/mnt"].iter().any(|r| at.starts_with(r))).then_some(at)
        })
        .collect();
    drives.sort();
    drives.dedup();
    drives
}

/// A path as /proc/mounts writes it: a space there is \040.
#[cfg(any(target_os = "linux", test))]
fn unescape(path: &str) -> String {
    let (bytes, mut out, mut i) = (path.as_bytes(), vec![], 0);
    while i < bytes.len() {
        let octal = bytes.get(i + 1..i + 4).filter(|_| bytes[i] == b'\\').and_then(|o| u8::from_str_radix(std::str::from_utf8(o).ok()?, 8).ok());
        out.push(octal.unwrap_or(bytes[i]));
        i += if octal.is_some() { 4 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The volumes in macOS's /Volumes but the startup disk, which is a link there.
/// shortcut: a disk image or a network volume counts as a USB drive too, until std or a crate here can tell them apart.
#[cfg(any(target_os = "macos", test))]
fn volumes_in(volumes: &Path) -> Vec<PathBuf> {
    let hidden = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().starts_with('.') || e.file_name().to_string_lossy().starts_with("com.apple.");
    let mut drives: Vec<PathBuf> = std::fs::read_dir(volumes).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && !hidden(e)).map(|e| e.path()).collect();
    drives.sort();
    drives
}

/// The Windows drive letters whose GetDriveTypeW, asked with "D:\", is DRIVE_REMOVABLE.
#[cfg(any(windows, test))]
fn removable_letters(drive_type: impl Fn(&str) -> u32) -> Vec<PathBuf> {
    const DRIVE_REMOVABLE: u32 = 2;
    ('D'..='Z').map(|l| format!("{l}:\\")).filter(|root| drive_type(root) == DRIVE_REMOVABLE).map(PathBuf::from).collect()
}

/// The USB drives plugged in now.
#[cfg(not(test))]
fn drives() -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    return std::fs::read("/proc/mounts").map(|m| mounted_drives(&String::from_utf8_lossy(&m))).unwrap_or_default();
    #[cfg(target_os = "macos")]
    return volumes_in(Path::new("/Volumes"));
    #[cfg(windows)]
    return removable_letters(|root| {
        let root: Vec<u16> = root.encode_utf16().chain([0]).collect();
        // SAFETY: a string ended by a zero, which the call only reads.
        unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) }
    });
}

/// Tests: the drives the test plugged in, never this computer's.
#[cfg(test)]
fn drives() -> Vec<PathBuf> {
    TEST_DRIVES.with_borrow(|d| d.clone())
}

#[cfg(test)]
thread_local!(static TEST_DRIVES: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(vec![]) });

/// Tests: the USB drives a chooser finds on this thread.
#[cfg(test)]
pub fn plug_in(drives: &[&Path]) {
    TEST_DRIVES.set(drives.iter().map(|d| d.to_path_buf()).collect());
}

/// A folder's own name; a root's ("/", "D:\") is its path.
fn name_of(dir: &Path) -> String {
    dir.file_name().map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl Files {
    pub fn new(dir: PathBuf, want: Want, ext: &'static str, name: &str, after: After, title: &str) -> Files {
        let mut f = Files { dir, want, ext, name: name.to_string(), after, title: title.to_string(), drives: vec![], entries: vec![], error: String::new() };
        f.read();
        f
    }

    /// A bundle is chosen, not entered: a folder with the file extension, where a build is wanted.
    fn bundle(&self, e: &Entry) -> bool {
        self.want == Want::Build && e.folder && e.name.ends_with(&format!(".{}", self.ext))
    }

    /// The folder's entries: folders first, then the files with the extension, by name, hidden ones left out.
    pub fn read(&mut self) {
        self.drives = drives();
        self.entries.clear();
        self.error.clear();
        let read = match std::fs::read_dir(&self.dir) {
            Ok(r) => r,
            Err(e) => {
                self.error = format!("Cannot read {}: {e}", self.dir.display());
                return;
            }
        };
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let meta = entry.metadata();
            let folder = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = meta.map(|m| m.len()).unwrap_or(0);
            if folder || (self.want != Want::Folder && name.ends_with(&format!(".{}", self.ext))) {
                self.entries.push(Entry { name, folder, size });
            }
        }
        self.entries.sort_by_key(|e| (!e.folder, e.name.to_lowercase()));
    }

    /// What a row does, by its number: the rows are Up, then what the want needs (the folder row; the name and Save
    /// rows), then the USB drives, then the entries.
    fn lead(&self) -> usize {
        match self.want {
            Want::Folder => 2,
            Want::Save => 3,
            _ => 1,
        }
    }

    pub fn rows(&self) -> Vec<SettingData> {
        let row = |label: String, value: String, kind: i32| SettingData { label: label.into(), value: value.into(), kind, ..Default::default() };
        let parent = self.dir.parent().map(|p| p.file_name().map_or("/".to_string(), |n| n.to_string_lossy().into_owned()));
        let mut rows = vec![SettingData { label: "‹ Up".into(), value: parent.unwrap_or_default().into(), kind: 2, ..Default::default() }];
        match self.want {
            Want::Folder => rows.push(row("Choose this folder".into(), format!("{} ›", self.dir.file_name().map_or("/".to_string(), |n| n.to_string_lossy().into_owned())), 2)),
            Want::Save => {
                rows.push(row("Name".into(), format!("{} ›", if self.name.is_empty() { "none" } else { &self.name }), 2));
                rows.push(row("Save here".into(), String::new(), 2));
            }
            _ => {}
        }
        rows.extend(self.drives.iter().map(|d| match self.drives.len() {
            1 => row("USB Drive".into(), format!("{} ›", name_of(d)), 2),
            _ => row(format!("USB Drive: {}", name_of(d)), "›".into(), 2),
        }));
        rows.extend(self.entries.iter().map(|e| {
            if e.folder && !self.bundle(e) {
                row(e.name.clone(), "›".into(), 2)
            } else {
                row(e.name.clone(), if e.folder { String::new() } else { size_text(e.size) }, 2)
            }
        }));
        rows
    }

    pub fn info(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        let mut lines = vec![head(&self.title)];
        lines.extend(wrap_path(&self.dir.display().to_string(), INFO_WIDTH).into_iter().map(line));
        if !self.error.is_empty() {
            lines.push(InfoLine { text: self.error.as_str().into(), failed: true, ..Default::default() });
        } else if self.entries.is_empty() {
            lines.push(line(match self.want {
                Want::Folder => "No folders here".into(),
                _ => format!("No folders or .{} files here", self.ext),
            }));
        }
        lines
    }

    /// Up to the parent; from a drive with none (Windows's D:\) to the user's own folder; false at the root.
    pub fn up(&mut self) -> bool {
        match self.dir.parent().map(Path::to_path_buf).or_else(|| self.drives.contains(&self.dir).then(|| start_dir(false))) {
            Some(p) => {
                self.dir = p;
                self.read();
                true
            }
            None => false,
        }
    }

    /// A row pressed: what it does.
    pub fn press(&mut self, at: usize) -> Pressed {
        let lead = self.lead();
        if at == 0 {
            self.up();
            return Pressed::Moved;
        }
        match (self.want, at) {
            (Want::Folder, 1) => return Pressed::Chosen(self.dir.clone()),
            (Want::Save, 1) => return Pressed::AskName,
            (Want::Save, 2) => {
                let name = self.name.trim();
                if name.is_empty() {
                    return Pressed::Nothing;
                }
                return Pressed::Chosen(self.dir.join(if name.ends_with(&format!(".{}", self.ext)) { name.to_string() } else { format!("{name}.{}", self.ext) }));
            }
            _ => {}
        }
        if let Some(drive) = self.drives.get(at - lead) {
            self.dir = drive.clone();
            self.read();
            return Pressed::Moved;
        }
        let Some(e) = self.entries.get(at - lead - self.drives.len()).cloned() else { return Pressed::Nothing };
        if e.folder && !self.bundle(&e) {
            self.dir = self.dir.join(&e.name);
            self.read();
            return Pressed::Moved;
        }
        if self.want == Want::Save {
            // A file of the folder: its name is the one to save as.
            self.name = e.name.trim_end_matches(&format!(".{}", self.ext)).to_string();
            return Pressed::Named;
        }
        Pressed::Chosen(self.dir.join(&e.name))
    }
}

#[derive(Debug, PartialEq)]
pub enum Pressed {
    Nothing,
    /// The folder changed: the list is new.
    Moved,
    /// The name is asked for on the keyboard.
    AskName,
    /// The name was set from a file in the folder.
    Named,
    Chosen(PathBuf),
}

/// A path on lines of at most `width` characters, broken after a slash (a word of a path is not cut unless it must be).
pub fn wrap_path(path: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in path.split_inclusive('/') {
        match lines.last_mut() {
            Some(l) if l.chars().count() + part.chars().count() <= width => l.push_str(part),
            _ => lines.push(part.to_string()),
        }
    }
    lines.into_iter().flat_map(|l| l.chars().collect::<Vec<_>>().chunks(width).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>()).collect()
}

/// "1.2 MB", as `juce::File::descriptionOfSizeInBytes` words a size.
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KB", "MB", "GB"];
    if bytes == 1 {
        return "1 byte".into();
    }
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024. && unit < UNITS.len() - 1 {
        size /= 1024.;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oscairn-ui-files-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Songs")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::create_dir_all(dir.join("Plug.clap")).unwrap();
        std::fs::write(dir.join("b.olib"), vec![0u8; 3000]).unwrap();
        std::fs::write(dir.join("a.olib"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        std::fs::write(dir.join("Songs").join("c.olib"), b"x").unwrap();
        dir
    }

    #[test]
    fn folders_then_files_of_the_kind_hidden_ones_left_out() {
        let dir = folder("list");
        let f = Files::new(dir.clone(), Want::File, "olib", "", After::Install, "Install");
        let labels: Vec<String> = f.rows().into_iter().map(|r| r.label.to_string()).collect();
        assert_eq!(labels, ["‹ Up", "Plug.clap", "Songs", "a.olib", "b.olib"]);
        assert_eq!(f.rows()[4].value.to_string(), "2.9 KB");
        assert_eq!(f.rows()[2].value.to_string(), "›");
    }

    #[test]
    fn a_press_enters_goes_up_and_chooses() {
        let dir = folder("press");
        let mut f = Files::new(dir.clone(), Want::File, "olib", "", After::Install, "Install");
        assert_eq!(f.press(2), Pressed::Moved, "Songs");
        assert_eq!(f.dir, dir.join("Songs"));
        assert_eq!(f.press(1), Pressed::Chosen(dir.join("Songs").join("c.olib")));
        assert_eq!(f.press(0), Pressed::Moved);
        assert_eq!(f.dir, dir);
        assert_eq!(f.press(4), Pressed::Chosen(dir.join("b.olib")));
    }

    #[test]
    fn a_folder_is_chosen_by_its_own_row() {
        let dir = folder("folder");
        let mut f = Files::new(dir.clone(), Want::Folder, "", "", After::Folder, "Index");
        let labels: Vec<String> = f.rows().into_iter().map(|r| r.label.to_string()).collect();
        assert_eq!(labels, ["‹ Up", "Choose this folder", "Plug.clap", "Songs"], "folders only");
        assert_eq!(f.press(1), Pressed::Chosen(dir.clone()));
        assert_eq!(f.press(3), Pressed::Moved);
        assert_eq!(f.press(1), Pressed::Chosen(dir.join("Songs")));
    }

    #[test]
    fn a_name_is_asked_and_the_extension_added() {
        let dir = folder("save");
        let mut f = Files::new(dir.clone(), Want::Save, "olib", "Evening", After::ExportItem("p".into()), "Export");
        let labels: Vec<String> = f.rows().into_iter().map(|r| r.label.to_string()).collect();
        assert_eq!(labels[..3], ["‹ Up", "Name", "Save here"]);
        assert_eq!(f.press(1), Pressed::AskName);
        assert_eq!(f.press(2), Pressed::Chosen(dir.join("Evening.olib")));
        f.name = "Evening.olib".into();
        assert_eq!(f.press(2), Pressed::Chosen(dir.join("Evening.olib")), "not twice");
        f.name.clear();
        assert_eq!(f.press(2), Pressed::Nothing);
        // A file of the folder gives its name.
        assert_eq!(f.press(5), Pressed::Named);
        assert_eq!(f.name, "a");
    }

    #[test]
    fn a_bundle_is_chosen_not_entered() {
        let dir = folder("build");
        let mut f = Files::new(dir.clone(), Want::Build, "clap", "", After::Folder, "Build");
        assert_eq!(f.press(1), Pressed::Chosen(dir.join("Plug.clap")));
        assert_eq!(f.press(2), Pressed::Moved, "Songs is entered");
    }

    #[test]
    fn a_folder_that_cannot_be_read_says_so() {
        let f = Files::new(PathBuf::from("/nonexistent-oscairn-folder"), Want::File, "olib", "", After::Install, "Install");
        assert!(f.info().iter().any(|l| l.failed && l.text.starts_with("Cannot read")));
    }

    #[test]
    fn a_usb_drive_is_a_row_in_every_folder() {
        let (dir, stick) = (folder("usb-from"), folder("usb-stick"));
        plug_in(&[&stick]);
        let labels = |f: &Files| f.rows().into_iter().map(|r| r.label.to_string()).collect::<Vec<_>>();
        let mut f = Files::new(dir.clone(), Want::File, "olib", "", After::Install, "Install");
        assert_eq!(labels(&f), ["‹ Up", "USB Drive", "Plug.clap", "Songs", "a.olib", "b.olib"]);
        assert_eq!(f.rows()[1].value.to_string(), format!("{} ›", name_of(&stick)));
        assert_eq!(f.press(5), Pressed::Chosen(dir.join("b.olib")), "the entries come after the drive");
        assert_eq!(f.press(1), Pressed::Moved);
        assert_eq!(f.dir, stick);
        assert_eq!(f.press(4), Pressed::Chosen(stick.join("a.olib")));
        // To save and to choose a folder: after their own rows.
        let mut f = Files::new(dir.clone(), Want::Save, "olib", "Evening", After::ExportItem("p".into()), "Export");
        assert_eq!(labels(&f)[..4], ["‹ Up", "Name", "Save here", "USB Drive"]);
        assert_eq!(f.press(3), Pressed::Moved);
        assert_eq!(f.press(2), Pressed::Chosen(stick.join("Evening.olib")));
        let mut f = Files::new(dir, Want::Folder, "", "", After::Folder, "Index");
        assert_eq!(f.press(2), Pressed::Moved);
        assert_eq!(f.press(1), Pressed::Chosen(stick));
        plug_in(&[]);
    }

    #[test]
    fn drives_are_named_when_several_and_found_again_with_each_folder() {
        let (dir, a, b) = (folder("usb-two"), folder("usb-a"), folder("usb-b"));
        let mut f = Files::new(dir.clone(), Want::File, "olib", "", After::Install, "Install");
        assert_eq!(f.rows()[1].label.to_string(), "Plug.clap", "none plugged in");
        plug_in(&[&a, &b]);
        f.press(2);
        assert_eq!(f.dir, dir.join("Songs"));
        assert_eq!(f.rows()[1].label.to_string(), format!("USB Drive: {}", name_of(&a)));
        assert_eq!(f.rows()[2].label.to_string(), format!("USB Drive: {}", name_of(&b)));
        // Pulled out while its row shows: said, and Up still leaves.
        std::fs::remove_dir_all(&b).unwrap();
        plug_in(&[&a]);
        assert_eq!(f.press(2), Pressed::Moved);
        assert!(f.info().iter().any(|l| l.failed && l.text.starts_with("Cannot read")));
        assert_eq!(f.rows().len(), 2);
        assert!(f.up());
        plug_in(&[]);
    }

    #[test]
    fn up_from_a_drive_with_no_parent_is_the_users_folder() {
        plug_in(&[Path::new("/")]); // as Windows's D:\
        let mut f = Files::new(PathBuf::from("/"), Want::File, "olib", "", After::Install, "Install");
        assert!(f.up());
        assert_eq!(f.dir, start_dir(false));
        plug_in(&[]);
    }

    #[test]
    fn linuxs_drives_are_the_usb_disks_mounted_for_the_user() {
        let mounts = "/dev/mmcblk2p2 / ext4 rw 0 0\n\
            /dev/mmcblk2p1 /run/media/mmcblk2p1 vfat rw 0 0\n\
            /dev/sdb1 /media/ana/Friday\\040Set exfat rw 0 0\n\
            /dev/sda1 /run/media/sda1 vfat rw 0 0\n\
            /dev/sda1 /run/media/sda1 vfat rw 0 0\n\
            /dev/sdc1 /mnt ext4 rw 0 0\n\
            /dev/sdd1 /home ext4 rw 0 0\n\
            /dev/sdd2 /media-server ext4 rw 0 0\n\
            tmpfs /media tmpfs rw 0 0\n\
            nas:/music /mnt/nas nfs rw 0 0\n";
        assert_eq!(mounted_drives(mounts), ["/media/ana/Friday Set", "/mnt", "/run/media/sda1"].map(PathBuf::from));
    }

    #[test]
    fn a_broken_mount_table_does_no_harm() {
        for m in ["", "\n\n", "/dev/sda1", "/dev/sda1 ", " /media/x", "/dev/sda1 /media/\\", "/dev/sda1 /media/\\04", "/dev/sda1 /media/\\777é\\é\\0é"] {
            mounted_drives(m);
        }
        assert_eq!(unescape("a\\040b\\134\\777\\"), "a b\\\\777\\");
        assert_eq!(unescape("\\303\\251"), "é");
    }

    #[cfg(unix)]
    #[test]
    fn macoss_drives_are_the_volumes_but_the_startup_disk() {
        let dir = folder("volumes"); // Plug.clap and Songs, a hidden folder and files
        std::os::unix::fs::symlink("/", dir.join("Macintosh HD")).unwrap();
        std::fs::create_dir(dir.join("com.apple.TimeMachine.localsnapshots")).unwrap();
        assert_eq!(volumes_in(&dir), [dir.join("Plug.clap"), dir.join("Songs")]);
        assert!(volumes_in(&dir.join("gone")).is_empty());
    }

    #[test]
    fn windowss_drives_are_the_removable_letters() {
        let kind = |root: &str| match root {
            "D:\\" => 3, // fixed
            "E:\\" | "Z:\\" => 2,
            _ => 1,
        };
        assert_eq!(removable_letters(kind), ["E:\\", "Z:\\"].map(PathBuf::from));
    }

    #[test]
    fn a_path_is_wrapped_after_its_slashes() {
        assert_eq!(wrap_path("/var/folders/hq/T/oscairn", 16), ["/var/folders/hq/", "T/oscairn"]);
        let lines = wrap_path("/a/b/c/d", 4);
        assert_eq!(lines, ["/a/", "b/c/", "d"]);
        assert!(wrap_path("/an-extremely-long-folder-name-without-any-break", 10).iter().all(|l| l.chars().count() <= 10));
    }

    #[test]
    fn sizes_are_worded_as_juces_are() {
        assert_eq!(size_text(1), "1 byte");
        assert_eq!(size_text(10), "10 bytes");
        assert_eq!(size_text(2048), "2.0 KB");
        assert_eq!(size_text(5 << 20), "5.0 MB");
    }

    #[test]
    fn sizes_are_worded_at_the_unit_edges() {
        assert_eq!(size_text(0), "0 bytes");
        assert_eq!(size_text(1023), "1023 bytes");
        assert_eq!(size_text(1024), "1.0 KB");
        assert_eq!(size_text(2047), "2.0 KB", "1.999 KB rounds to the next tenth's unit, it rounds, it does not floor");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(1 << 20), "1.0 MB");
        assert_eq!(size_text(1 << 30), "1.0 GB");
        assert!(size_text(u64::MAX).ends_with("GB"), "no unit above GB");
    }

    #[test]
    fn an_empty_path_wraps_to_nothing_and_the_root_to_one_line() {
        assert_eq!(wrap_path("", 16), Vec::<String>::new());
        assert_eq!(wrap_path("/", 4), ["/"]);
    }

    #[test]
    fn a_line_is_width_characters_and_a_word_is_kept_until_it_must_be_cut() {
        for width in [1usize, 2, 3, 17, 60] {
            for path in ["/a b/c d/e", "/x", "/ first ", "/letters", "no-slashes-here"] {
                let lines = wrap_path(path, width);
                assert!(!lines.is_empty(), "a path always yields a line, width {width}");
                let joined = lines.join("");
                assert_eq!(joined, path, "wrapping never drops or misplaces text");
                assert!(lines.iter().all(|l| l.chars().count() <= width), "no line over {width} chars");
            }
        }
    }

    #[test]
    fn wrapping_never_splits_a_character() {
        let path = "/naïve-file/é章";
        let lines = wrap_path(path, 3);
        let joined: String = lines.iter().flat_map(|l| l.chars()).collect();
        assert_eq!(joined, path, "multi-byte characters stay whole");
    }

    #[test]
    fn a_press_out_of_range_or_well_above_is_nothing() {
        let dir = folder("outofrange");
        let mut f = Files::new(dir, Want::File, "olib", "", After::Install, "Install");
        assert_eq!(f.press(1000), Pressed::Nothing);
    }

    #[test]
    fn up_is_false_at_the_root() {
        let mut f = Files::new(PathBuf::from("/"), Want::File, "olib", "", After::Install, "Install");
        assert!(!f.up());
        assert_eq!(f.dir, PathBuf::from("/"));
    }

    #[test]
    fn a_folder_with_nothing_of_the_kind_says_so() {
        let dir = std::env::temp_dir().join(format!("oscairn-ui-files-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let f = Files::new(dir, Want::File, "olib", "", After::Install, "Install");
        let text: Vec<String> = f.info().into_iter().map(|l| l.text.to_string()).collect();
        assert!(text.iter().any(|t| t.contains("No folders or .olib files here")));
    }

    #[test]
    fn start_dir_uses_documents_then_home_then_the_root() {
        let home = std::env::temp_dir().join(format!("oscairn-ui-files-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        // Documents exists: a file chooser starts there, Music for a folder to index.
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        std::fs::create_dir_all(home.join("Music")).unwrap();
        assert_eq!(start_dir_at(&home, false), home.join("Documents"));
        assert_eq!(start_dir_at(&home, true), home.join("Music"));
        // No Documents: the home folder itself.
        std::fs::remove_dir_all(home.join("Documents")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(start_dir_at(&home, false), home);
        // A home that does not exist: the root.
        assert_eq!(start_dir_at(&home.join("gone"), false), PathBuf::from("/"));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
