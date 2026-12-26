// SPDX-License-Identifier: AGPL-3.0-or-later
//! Puts a system update (update.rs) on a device whose systems are folders side by side (RFC 0028, "Installing
//! one on the FANTOM"): checked, unpacked beside the running system, and named as the one to try at the next
//! power-on. The running system, the link that names it and the user's content are never written to: the boot
//! script moves the link once the new system has run (devices/roland-fantom0/bundle/oscairn-fantom-boot).
use crate::update::{Update, MAX_SIZE};
use crate::{is_sha256, rules, space, Error, Result};
use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Left free on the drive whatever an update needs: the engine saves while one is written.
pub const KEEP_FREE: u64 = 256 << 20;
/// The user's content, in a system's folder: the mount of the folder outside it, so empty when nothing is mounted.
const CONTENT: &str = "root/.local/share/oscairn";
const RELEASE: &str = "etc/oscairn-release";
const PROGRAMS: [&str; 4] = ["oscairn-fantom-boot", "oscairn-fantom-start", "oscairn-fantom-stop", "start-chroot.sh"];

pub struct Device {
    /// The folder holding the systems (`oscairn-<release>`) and the link `oscairn-current`.
    pub base: PathBuf,
    /// The boot folder, outside every system: what to try next, what came of it, the user's keys.
    pub boot: PathBuf,
    /// The device profile's ID.
    pub profile: String,
    /// `/proc/mounts`.
    pub mounts: PathBuf,
    /// The bytes free where a path is.
    pub free: fn(&Path) -> Option<u64>,
}

/// An update found on a drive: its release and its file.
pub type Found = (String, PathBuf);

/// Held while an update is installed; let go by name, as a child started meanwhile may hold the file too.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn other(why: impl Into<String>) -> Error {
    Error::Other(why.into())
}

/// Whether release `a` is newer than, older than or the same as `b`, as semantic versions order them; None when either is not one.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let split = |v: &str| -> Option<(String, Option<String>)> {
        let (n, pre) = v.split_once('-').map_or((v, None), |(n, p)| (n, Some(p.to_owned())));
        rules::dotted_version(n).then(|| (n.to_owned(), pre))
    };
    let ((a, a_pre), (b, b_pre)) = (split(a)?, split(b)?);
    let numbers = if rules::older_dotted(&a, &b) {
        Ordering::Less
    } else if rules::older_dotted(&b, &a) {
        Ordering::Greater
    } else {
        Ordering::Equal
    };
    // Numbers before words, a number by its value; a release after its own pre-releases.
    let parts = |p: &str| -> Vec<(bool, u64, String)> {
        p.split('.').map(|s| s.parse().map_or_else(|_| (true, 0, s.to_owned()), |n| (false, n, String::new()))).collect()
    };
    Some(numbers.then_with(|| match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => parts(&a).cmp(&parts(&b)),
    }))
}

/// A system's folder name, as this and the boot script take one: of one part, never the link, the boot or the data folder.
fn system_name(name: &str) -> bool {
    rules::plain_id(name) && name.starts_with("oscairn-") && !matches!(name, "oscairn-current" | "oscairn-boot" | "oscairn-data")
}

fn filled(dir: &Path) -> Result<bool> {
    match fs::read_dir(dir) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Error::io(e, dir)),
    }
}

/// Writes `path` whole or not at all, a power cut included.
fn put(path: &Path, text: &str) -> Result<()> {
    let part = path.with_extension("part");
    let io = |e| Error::io(e, path);
    let mut f = File::create(&part).map_err(io)?;
    f.write_all(text.as_bytes()).and_then(|()| f.sync_all()).map_err(io)?;
    fs::rename(&part, path).map_err(io)?;
    path.parent().map_or(Ok(()), |dir| File::open(dir).and_then(|d| d.sync_all())).map_err(io)
}

impl Device {
    fn note(&self, name: &str) -> Option<String> {
        let text = fs::read_to_string(self.boot.join(name)).ok()?;
        text.lines().next().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty())
    }

    /// The system `oscairn-current` names.
    pub fn running(&self) -> Result<String> {
        let link = self.base.join("oscairn-current");
        let to = fs::canonicalize(&link).map_err(|e| Error::io(e, &link))?;
        let base = fs::canonicalize(&self.base).map_err(|e| Error::io(e, &self.base))?;
        let name = to.file_name().and_then(|n| n.to_str()).filter(|n| system_name(n) && to.parent() == Some(&base));
        name.map(str::to_owned).ok_or_else(|| other(format!("{} does not name a system in {}", link.display(), base.display())))
    }

    /// The release of a system this installed; None for one put there by hand.
    pub fn release(&self, system: &str) -> Option<String> {
        fs::read_to_string(self.base.join(system).join(RELEASE)).ok().map(|t| t.trim().to_owned()).filter(|r| rules::plain_id(r))
    }

    /// The public keys trusted for updates: those the running system came with, and the user's in the boot folder.
    fn keys(&self, running: &str) -> Vec<String> {
        let folders = [self.base.join(running).join("usr/share/oscairn/update-keys"), self.boot.join("update-keys")];
        let files = folders.iter().filter_map(|d| fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path());
        files
            .filter(|p| p.extension().is_some_and(|e| e == "pub"))
            .filter_map(|p| fs::read_to_string(p).ok())
            .map(|t| t.trim().to_owned())
            .filter(|k| is_sha256(k))
            .collect()
    }

    /// The folder outside every system that holds the user's content, which `start-chroot.sh` mounts.
    fn content(&self) -> Result<PathBuf> {
        let why =
            "the user's content is inside the system an update would replace; move it out first (docs/fantom-0.md, \"The data folder outside the bundle\")";
        let named = self.note("data-folder").map(PathBuf::from).ok_or_else(|| other(why))?;
        let content = fs::canonicalize(&named).map_err(|e| Error::io(e, &named))?;
        if content.is_dir() {
            Ok(content)
        } else {
            Err(other(format!("{} is not a folder", content.display())))
        }
    }

    /// Deletes a folder of ours in `base`: never the running system, nor one with anything mounted under it (the user's
    /// content would go through the mount), nor one that holds content or the content's folder.
    fn remove(&self, name: &str, running: &str) -> Result<()> {
        let dir = self.base.join(name);
        if fs::symlink_metadata(&dir).is_err() {
            return Ok(());
        }
        let no = |why: &str| Err(other(format!("{} is not removed: {why}", dir.display())));
        if name == running || dir.is_symlink() || !dir.is_dir() {
            return no("it is not a system that is out of use");
        }
        let real = fs::canonicalize(&dir).map_err(|e| Error::io(e, &dir))?;
        let mounts = fs::read_to_string(&self.mounts).map_err(|e| Error::io(e, &self.mounts))?;
        if mounts.lines().filter_map(|l| l.split(' ').nth(1)).any(|at| Path::new(at).starts_with(&real)) {
            return no("something is still mounted in it; restart the instrument first");
        }
        if self.content()?.starts_with(&real) || filled(&dir.join(CONTENT))? {
            return no("it holds the user's content");
        }
        fs::remove_dir_all(&dir).map_err(|e| Error::io(e, &dir))
    }

    fn room(&self, needed: u64) -> Result<()> {
        let free = (self.free)(&self.base).ok_or_else(|| other(format!("cannot read the free space of {}", self.base.display())))?;
        let wanted = needed.saturating_add(KEEP_FREE);
        if free < wanted {
            return Err(other(format!("not enough space: {} MB needed, {} MB free", wanted.div_ceil(1_000_000), free / 1_000_000)));
        }
        Ok(())
    }

    /// One install or download at a time.
    fn lock(&self) -> Result<Lock> {
        let path = self.boot.join("update.lock");
        let f = File::create(&path).map_err(|e| Error::io(e, &path))?;
        f.try_lock().map_err(|_| other("another update is being installed"))?;
        Ok(Lock(f))
    }

    /// Checks an update whole and unpacks it beside the running system, to be tried at the next power-on. An update
    /// not newer than the running system is refused unless `older`. Returns the new system's release.
    pub fn install(&self, file: &Path, older: bool) -> Result<String> {
        let _lock = self.lock()?;
        self.install_locked(file, older)
    }

    fn install_locked(&self, file: &Path, older: bool) -> Result<String> {
        let running = self.running()?;
        self.content()?;
        let update = Update::open(file, &self.profile, &self.keys(&running))?;
        let release = update.manifest.release.clone();
        let [system] = update.manifest.files.as_slice() else { return Err(other("this device's update is one file, `system`")) };
        let name = format!("oscairn-{release}");
        if system.name != "system" {
            return Err(other("this device's update is one file, `system`"));
        }
        if !system_name(&name) {
            return Err(other(format!("a release cannot be called {release}")));
        }
        if name == running {
            return Err(other(format!("{release} is the system that runs")));
        }
        if let Some(now) = self.release(&running) {
            if !older && compare(&release, &now) != Some(Ordering::Greater) {
                return Err(other(format!("{release} is not newer than {now}, which runs; --older installs it all the same")));
            }
        }
        update.check()?; // whole, before anything on the device changes

        // The system neither running nor next gives its place: the one before, or one that failed or was never tried.
        for old in ["update-spare", "update-next"].iter().filter_map(|n| Some((*n, self.note(n)?))) {
            if system_name(&old.1) {
                self.remove(&old.1, &running)?;
            }
            fs::remove_file(self.boot.join(old.0)).map_err(|e| Error::io(e, &self.boot.join(old.0)))?;
        }
        let target = self.base.join(&name);
        if fs::symlink_metadata(&target).is_ok() {
            return Err(other(format!("{} is there already, and no update put it there", target.display())));
        }
        let (packed, unpacked) = (self.base.join(".oscairn-update.packed"), self.base.join(".oscairn-update.unpacked"));
        // Left by an install a power cut ended. No system ever runs from there, so nothing of the user's is in it.
        let clear = || {
            let _ = fs::remove_file(&packed);
            let _ = fs::remove_dir_all(&unpacked);
        };
        clear();
        let done = (|| {
            self.room(system.size)?;
            let mut out = File::create(&packed).map_err(|e| Error::io(e, &packed))?;
            update.read(system, |bytes| out.write_all(bytes).map_err(|e| Error::io(e, &packed)))?;
            out.sync_all().map_err(|e| Error::io(e, &packed))?;
            self.unpack(&packed, &unpacked)?;
            put(&unpacked.join(RELEASE), &format!("{release}\n"))?;
            let _ = fs::remove_file(self.boot.join("update-result"));
            rustix::fs::sync(); // every file of it, before anything names it
            fs::rename(&unpacked, &target).map_err(|e| Error::io(e, &target))?;
            put(&self.boot.join("update-next"), &format!("{name}\n"))
        })();
        clear();
        if done.is_err() {
            let _ = self.remove(&name, &running);
        }
        done.map(|()| release)
    }

    /// Unpacks the checked gzipped tar into `to`, a new folder, and sees that it is a system this device can start.
    fn unpack(&self, packed: &Path, to: &Path) -> Result<()> {
        // A gzip file ends with its unpacked size, modulo 4 GiB, which a system stays far under.
        let mut size = [0; 4];
        let mut f = File::open(packed).map_err(|e| Error::io(e, packed))?;
        f.seek(SeekFrom::End(-4)).and_then(|_| f.read_exact(&mut size)).map_err(|e| Error::io(e, packed))?;
        self.room(u32::from_le_bytes(size).into())?;
        fs::create_dir(to).map_err(|e| Error::io(e, to))?;
        let out = Command::new("tar").arg("-xzf").arg(packed).arg("-C").arg(to).stdin(Stdio::null()).output().map_err(|e| Error::io(e, Path::new("tar")))?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            return Err(other(format!("the update does not unpack: {}", said.lines().next().unwrap_or("tar failed"))));
        }
        use std::os::unix::fs::PermissionsExt;
        let runs = |p: &&str| fs::symlink_metadata(to.join(p)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o100 != 0);
        if let Some(missing) = PROGRAMS.iter().find(|p| !runs(p)) {
            return Err(other(format!("the update is not a system for this device: no {missing}")));
        }
        if filled(&to.join(CONTENT))? {
            return Err(other("the update carries files where the user's content goes"));
        }
        Ok(())
    }

    /// The system that ran before the last update, when it can be gone back to.
    fn spare(&self, running: &str) -> Result<String> {
        let spare = self.note("update-spare").filter(|s| system_name(s) && s != running && self.base.join(s).join("oscairn-fantom-start").is_file());
        let spare = spare.ok_or_else(|| other("there is no previous system on this device"))?;
        if self.note("update-result").is_some_and(|r| r.starts_with("failed")) {
            return Err(other(format!("{spare} did not start when it was tried")));
        }
        Ok(spare)
    }

    /// Names the system that ran before the last update as the one to try at the next power-on.
    pub fn previous(&self) -> Result<String> {
        let _lock = self.lock()?;
        let running = self.running()?;
        self.content()?;
        let spare = self.spare(&running)?;
        put(&self.boot.join("update-next"), &format!("{spare}\n"))?;
        fs::remove_file(self.boot.join("update-spare")).map_err(|e| Error::io(e, &self.boot))?;
        Ok(spare)
    }

    /// What runs, what is tried next and how the last update went, a line each.
    pub fn status(&self) -> Result<String> {
        let running = self.running()?;
        let mut text = format!("running {running}{}\n", self.release(&running).map(|r| format!(" (release {r})")).unwrap_or_default());
        for (note, says) in [("update-next", "next power-on tries"), ("update-spare", "also here"), ("update-result", "last update")] {
            if let Some(line) = self.note(note) {
                text += &format!("{says} {line}\n");
            }
        }
        Ok(text)
    }

    /// What `status` says, for a screen (`oscairn-update --json`): each a release, or the system's name when it has none; empty
    /// when there is none. `previous` is there only when it can be gone back to, `failed` when the last update did not start
    /// ("1.1.0: why"), `blocked` why no update can be installed here yet.
    pub fn state(&self) -> Result<Vec<(&'static str, String)>> {
        let running = self.running()?;
        let called = |system: &str| self.release(system).unwrap_or_else(|| system.to_owned());
        let failed = self.note("update-result").and_then(|r| r.strip_prefix("failed ").map(str::to_owned));
        Ok(vec![
            ("running", called(&running)),
            ("next", self.note("update-next").filter(|n| system_name(n)).map(|n| called(&n)).unwrap_or_default()),
            ("previous", self.spare(&running).map(|s| called(&s)).unwrap_or_default()),
            ("failed", failed.map(|f| f.split_once(": ").map_or(f.clone(), |(s, why)| format!("{}: {why}", if system_name(s) { called(s) } else { s.to_owned() }))).unwrap_or_default()),
            ("blocked", self.content().err().map(|e| e.to_string()).unwrap_or_default()),
        ])
    }

    /// The newest update for this device, signed by a key it trusts, at the top of `folders` (USB drives), newer than what
    /// runs, with its release; and why each other `.oupdate` there is not it.
    pub fn find(&self, folders: &[PathBuf]) -> Result<(Option<Found>, Vec<String>)> {
        let running = self.running()?;
        let (keys, now) = (self.keys(&running), self.release(&running));
        let (mut best, mut not): (Option<Found>, _) = (None, Vec::new());
        let files = folders.iter().filter_map(|d| fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path());
        for path in files.filter(|p| p.extension().is_some_and(|e| e == "oupdate")) {
            let release = match Update::open(&path, &self.profile, &keys) {
                Ok(u) => u.manifest.release,
                Err(e) => {
                    not.push(format!("{}: {e}", path.display()));
                    continue;
                }
            };
            let newer = |than: &str| compare(&release, than) == Some(Ordering::Greater);
            if now.as_deref().is_some_and(|n| !newer(n)) {
                not.push(format!("{}: {release} is not newer than what runs", path.display()));
            } else if best.as_ref().is_none_or(|(b, _)| newer(b)) {
                best = Some((release, path));
            }
        }
        Ok((best, not))
    }

    /// The release published at `url`, when it is newer than what runs. `curl` is the command that fetches, with its first
    /// arguments. What it says is not signed: it decides only whether to download, never what is installed.
    pub fn published(&self, url: &str, curl: &[String]) -> Result<Option<String>> {
        let mut text = Vec::new();
        fetch(curl, &format!("{url}/oscairn-{}.release", self.profile), 65, |b| {
            text.extend_from_slice(b);
            Ok(())
        })?;
        let release = String::from_utf8(text)
            .ok()
            .map(|t| t.trim().to_owned())
            .filter(|r| rules::plain_id(r))
            .ok_or_else(|| other("the published release is not a version"))?;
        let now = self.release(&self.running()?);
        Ok(now.is_none_or(|n| compare(&release, &n) == Some(Ordering::Greater)).then_some(release))
    }

    /// Downloads the update published at `url` and installs it as one from a drive.
    // shortcut: a download cut off starts over, resume it (curl -C) when updates are too big for that.
    pub fn download(&self, url: &str, curl: &[String]) -> Result<String> {
        let _lock = self.lock()?;
        let path = self.base.join(".oscairn-update.download");
        let done = (|| {
            let most = (self.free)(&self.base).unwrap_or(0).saturating_sub(KEEP_FREE).min(MAX_SIZE);
            let mut out = File::create(&path).map_err(|e| Error::io(e, &path))?;
            fetch(curl, &format!("{url}/oscairn-{}.oupdate", self.profile), most, |b| out.write_all(b).map_err(|e| Error::io(e, &path)))?;
            self.install_locked(&path, false)
        })();
        let _ = fs::remove_file(&path);
        done
    }
}

impl Default for Device {
    fn default() -> Device {
        Device {
            base: "/home/root".into(),
            boot: "/home/root/oscairn-boot".into(),
            profile: String::new(),
            mounts: "/proc/mounts".into(),
            free: space::available,
        }
    }
}

/// Fetches `url` over HTTPS, at most `most` bytes, given up on after a minute with nothing coming.
fn fetch(curl: &[String], url: &str, most: u64, mut sink: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let (program, first) = curl.split_first().ok_or_else(|| other("no curl to download with"))?;
    if !url.starts_with("https://") {
        return Err(other(format!("not an https address: {url}")));
    }
    let mut child = Command::new(program)
        .args(first)
        .args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "15", "--speed-limit", "1", "--speed-time", "60", "--"])
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| Error::io(e, Path::new(program)))?;
    let read = (|| {
        let mut from = child.stdout.take().ok_or_else(|| other("no output from curl"))?;
        let (mut buffer, mut got) = (vec![0; 64 << 10], 0u64);
        loop {
            let n = from.read(&mut buffer).map_err(|e| Error::io(e, Path::new(url)))?;
            got += n as u64;
            if n == 0 {
                return Ok(());
            }
            if got > most {
                return Err(other(format!("{url} is larger than there is room for")));
            }
            sink(buffer.get(..n).unwrap_or_default())?;
        }
    })();
    if read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| Error::io(e, Path::new(program)))?;
    read?;
    if status.success() {
        Ok(())
    } else {
        Err(other(format!("cannot download {url} ({status})")))
    }
}
