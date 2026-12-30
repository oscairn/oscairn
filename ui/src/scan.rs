// SPDX-License-Identifier: AGPL-3.0-or-later
//! The plugins a part can add: found as the JUCE app finds them (hosts/standalone/PartsModel.cpp's
//! `bundledPlugins`, core/clap-host's `kick::clap::scan`), by the isolated scanner `oscairn-plugin-scan`
//! beside the program, run once per plugin file (`--worker FILE`, 5 s, its output at most 4 MiB, killed
//! at either) over the plugin folder (`--plugins DIR`, else `plugins` beside the program, else
//! `../lib/clap`), CLAP files then LV2 bundles. Its output is the helper's wire format (`KICKCLAP1`,
//! little-endian numbers and length-prefixed strings), read here with every length checked. The engine
//! is not involved: this is a helper process, as in the JUCE app, so there is no control request.
//! A plugin that fails to scan is left out.

use std::collections::BTreeSet;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAGIC: &[u8] = b"KICKCLAP1\n";
const MAX_WIRE: usize = 4 << 20;
pub const TIMEOUT: Duration = Duration::from_millis(5000);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plugin {
    pub path: String,
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub features: Vec<String>,
}

impl Plugin {
    /// "Instrument" or "Effect", as the JUCE chain colors them: a plugin that makes sound from notes.
    pub fn is_instrument(&self) -> bool {
        self.features.iter().any(|f| f == "instrument")
    }
}

/// What the part's menu shows: the name without its vendor ("Oscairn Basic Synth" from Oscairn is
/// "Basic Synth"), by name.
pub fn choices(mut plugins: Vec<Plugin>) -> Vec<Plugin> {
    for p in &mut plugins {
        if !p.vendor.is_empty() && p.name.len() > p.vendor.len() + 1 && p.name.starts_with(&format!("{} ", p.vendor)) {
            p.name = p.name[p.vendor.len() + 1..].to_string();
        }
    }
    plugins.sort_by(|a, b| a.name.cmp(&b.name));
    plugins
}

/// The plugin folder as the JUCE app has it.
pub fn plugin_dir(given: Option<&str>) -> PathBuf {
    if let Some(d) = given.filter(|d| !d.is_empty()) {
        return d.into();
    }
    let exe = base();
    let bundled = exe.join("plugins");
    let installed = exe.join("../lib/clap");
    if bundled.is_dir() {
        bundled
    } else {
        installed
    }
}

/// The scanner beside the program.
pub fn scanner() -> PathBuf {
    base().join(format!("oscairn-plugin-scan{}", std::env::consts::EXE_SUFFIX))
}

/// The folder the program's plugins and scanner are beside: `set_base`'s, else the program's (in a DAW the program is
/// the DAW, so the editor names its plugin binary's folder, embed.rs).
static BASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

#[cfg(feature = "embed")]
pub fn set_base(folder: PathBuf) {
    let _ = BASE.set(folder);
}

fn base() -> PathBuf {
    BASE.get().cloned().or_else(|| std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))).unwrap_or_default()
}

/// Files with `extension` under `root`, as `kick::clap::findBinaries`: at most eight levels down,
/// a match that is a folder (a bundle) not entered, 8192 at most, each once.
fn find_binaries(root: &Path, extension: &str) -> BTreeSet<PathBuf> {
    fn walk(dir: &Path, depth: usize, extension: &str, found: &mut BTreeSet<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            if found.len() >= 8192 {
                return;
            }
            let path = e.path();
            if path.extension().is_some_and(|x| x.to_string_lossy() == extension.trim_start_matches('.')) {
                if let Ok(p) = std::fs::canonicalize(&path) {
                    found.insert(p);
                }
            } else if depth < 8 && path.is_dir() {
                walk(&path, depth + 1, extension, found);
            }
        }
    }
    let mut found = BTreeSet::new();
    if root.extension().is_some_and(|x| x.to_string_lossy() == extension.trim_start_matches('.')) {
        if let Ok(p) = std::fs::canonicalize(root) {
            found.insert(p);
        }
    } else if root.is_dir() {
        walk(root, 0, extension, &mut found);
    }
    found
}

/// The helper on one file: its stdout, or why not (it ended badly, took more than `timeout`, or said more than 4 MiB).
fn run_helper(helper: &Path, binary: &Path, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut command = Command::new(helper);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)] // CREATE_NO_WINDOW; what it starts ends with it, by its own Job Object (oscairn_clap_host::isolated::confine)
    command.creation_flags(0x0800_0000);
    command.arg("--worker").arg(binary).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = crate::apps::spawn(&mut command).map_err(|e| format!("Cannot launch the scanner helper: {e}"))?;
    // The write end of its stdin stays here: the helper ends itself if this process dies.
    let _life = child.stdin.take();
    let mut out = child.stdout.take().ok_or("no pipe")?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = (&mut out).take(MAX_WIRE as u64 + 1).read_to_end(&mut bytes);
        bytes
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if start.elapsed() > timeout => {
                // The helper's process group, as the C++ scanner kills it: whatever it started goes too.
                // SAFETY: kill(2) on the group of a child this function started and still holds.
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL)
                };
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err("Plugin scan timed out".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => break Err(e),
        }
    };
    let bytes = reader.join().unwrap_or_default();
    match status {
        Ok(s) if s.success() && bytes.len() <= MAX_WIRE => Ok(bytes),
        Ok(s) if s.success() => Err("Plugin scanner output exceeded size limit".into()),
        _ => Err("Plugin crashed or failed during scan".into()),
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn number(&mut self) -> Option<u32> {
        let b = self.bytes.get(self.at..self.at + 4)?;
        self.at += 4;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn field(&mut self) -> Option<String> {
        let n = self.number()? as usize;
        if n > MAX_WIRE {
            return None;
        }
        let b = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(String::from_utf8_lossy(b).into_owned())
    }
}

/// The helper's output read as `decodeScan` does, every count and length bounded; None for anything it would refuse.
#[cfg(test)]
pub fn decode(bytes: &[u8]) -> Option<Vec<Plugin>> {
    decode_versions(bytes).map(|found| found.into_iter().map(|(p, _)| p).collect())
}

/// The same, each plugin with its own version (which the Library's Catalog compares with a repository's).
pub fn decode_versions(bytes: &[u8]) -> Option<Vec<(Plugin, String)>> {
    if bytes.len() > MAX_WIRE {
        return None;
    }
    let start = bytes.windows(MAGIC.len()).rposition(|w| w == MAGIC)?;
    let mut r = Reader { bytes, at: start + MAGIC.len() };
    let count = r.number()?;
    if count > 4096 {
        return None;
    }
    let mut plugins = Vec::new();
    for _ in 0..count {
        let mut p = Plugin { path: r.field()?, id: r.field()?, name: r.field()?, vendor: r.field()?, ..Default::default() };
        let version = r.field()?;
        let _description = r.field()?;
        let features = r.number()?;
        if features > 128 {
            return None;
        }
        for _ in 0..features {
            p.features.push(r.field()?);
        }
        let (discovery, presets) = (r.number()?, r.number()?);
        if discovery > 1 || presets > 4096 {
            return None;
        }
        for _ in 0..presets {
            let _ = (r.field()?, r.number()?, r.field()?, r.field()?);
        }
        if p.path.is_empty() || p.id.is_empty() || p.name.is_empty() {
            return None;
        }
        plugins.push((p, version));
    }
    let failures = r.number()?;
    if failures > 8192 {
        return None;
    }
    for _ in 0..failures {
        let _ = (r.field()?, r.field()?);
    }
    (r.at == bytes.len()).then_some(plugins)
}

/// All plugin folders to scan for "+ Add" and Routing (#1008): when `--plugins` is given, only that folder;
/// otherwise bundled plugins beside the program, installed package plugins under
/// `<data_home>/Plugins/{clap,lv2}/*/<current_platform>`, and standard desktop CLAP folders.
pub fn plugin_dirs(given: Option<&str>) -> Vec<PathBuf> {
    plugin_dirs_in(given, crate::settings::data_dir().as_deref())
}

fn plugin_dirs_in(given: Option<&str>, data: Option<&Path>) -> Vec<PathBuf> {
    if let Some(d) = given.filter(|d| !d.is_empty()) {
        return vec![d.into()];
    }
    let mut dirs = vec![plugin_dir(None)];
    if let Some(data) = data {
        let platform = crate::library::platform();
        let mut installed = BTreeSet::new();
        'formats: for format in ["clap", "lv2"] {
            let Ok(entries) = std::fs::read_dir(data.join("Plugins").join(format)) else { continue };
            for entry in entries.flatten() {
                if installed.len() >= 4096 {
                    break 'formats;
                }
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let plat_dir = entry.path().join(&platform);
                if std::fs::symlink_metadata(&plat_dir).is_ok_and(|m| m.file_type().is_dir()) {
                    installed.insert(plat_dir);
                }
            }
        }
        dirs.extend(installed);
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let user_clap = PathBuf::from(home).join("Library/Audio/Plug-Ins/CLAP");
            if user_clap.is_dir() {
                dirs.push(user_clap);
            }
        }
        let sys_clap = PathBuf::from("/Library/Audio/Plug-Ins/CLAP");
        if sys_clap.is_dir() {
            dirs.push(sys_clap);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let user_clap = PathBuf::from(home).join(".clap");
            if user_clap.is_dir() {
                dirs.push(user_clap);
            }
        }
        let sys_clap = PathBuf::from("/usr/lib/clap");
        if sys_clap.is_dir() {
            dirs.push(sys_clap);
        }
    }
    #[cfg(windows)]
    {
        if let Some(common) = std::env::var_os("COMMONPROGRAMFILES") {
            let sys_clap = PathBuf::from(common).join("CLAP");
            if sys_clap.is_dir() {
                dirs.push(sys_clap);
            }
        }
    }
    dirs
}

/// Compare two version strings numerically by dot-separated parts so `0.15.3 > 0.15.2` and `0.10.0 > 0.9.0`.
fn newer_version(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> { s.split(['.', '-', '+']).take_while(|p| !p.is_empty()).map_while(|p| p.parse::<u64>().ok()).collect() };
    let (a, b) = (parse(candidate), parse(current));
    if !a.is_empty() && !b.is_empty() {
        return a > b;
    }
    candidate > current
}

/// Oscairn's own CLAP plugin ID: never offer to host Oscairn inside itself (#1018).
fn is_self_plugin(id: &str) -> bool {
    id.eq_ignore_ascii_case("org.oscairn.oscairn")
}

/// Every plugin across `folders` the helper describes, deduplicated by plugin ID keeping the newest version (#1008).
pub fn scan_dirs(folders: &[PathBuf], helper: &Path, timeout: Duration) -> Vec<Plugin> {
    let mut by_id: std::collections::BTreeMap<String, (Plugin, String)> = std::collections::BTreeMap::new();
    let mut seen_paths = BTreeSet::new();
    for folder in folders {
        for extension in [".clap", ".lv2"] {
            for binary in find_binaries(folder, extension) {
                if !seen_paths.insert(binary.clone()) {
                    continue;
                }
                if let Some(found) = run_helper(helper, &binary, timeout).ok().and_then(|b| decode_versions(&b)) {
                    for (plugin, version) in found {
                        if is_self_plugin(&plugin.id) {
                            continue;
                        }
                        match by_id.get(&plugin.id) {
                            Some((_, cur)) if !newer_version(&version, cur) => {}
                            _ => {
                                by_id.insert(plugin.id.clone(), (plugin, version));
                            }
                        }
                    }
                }
            }
        }
    }
    by_id.into_values().map(|(p, _)| p).collect()
}

/// Every plugin under `folder` the helper describes, CLAP files then LV2 bundles; blocks, so off the UI thread.
#[cfg(test)]
pub fn scan(folder: &Path, helper: &Path, timeout: Duration) -> Vec<Plugin> {
    let mut plugins = Vec::new();
    for extension in [".clap", ".lv2"] {
        for binary in find_binaries(folder, extension) {
            if let Some(found) = run_helper(helper, &binary, timeout).ok().and_then(|b| decode(&b)) {
                plugins.extend(found.into_iter().filter(|p| !is_self_plugin(&p.id)));
            }
        }
    }
    plugins
}

/// The same, each plugin's ID with its own version: what the Library's Catalog tells the plugins that come with the app by.
pub fn scan_versions(folder: &Path, helper: &Path, timeout: Duration) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for extension in [".clap", ".lv2"] {
        for binary in find_binaries(folder, extension) {
            if let Some(plugins) = run_helper(helper, &binary, timeout).ok().and_then(|b| decode_versions(&b)) {
                found.extend(plugins.into_iter().filter(|(p, _)| !is_self_plugin(&p.id)).map(|(p, v)| (p.id, v)));
            }
        }
    }
    found
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn number(out: &mut Vec<u8>, n: u32) {
        out.extend(n.to_le_bytes());
    }
    fn field(out: &mut Vec<u8>, s: &str) {
        number(out, s.len() as u32);
        out.extend(s.as_bytes());
    }

    /// What the helper writes for `plugins` as (path, id, name, vendor, features), as `encodeScan` does.
    pub fn encode(plugins: &[(&str, &str, &str, &str, &[&str])]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        number(&mut out, plugins.len() as u32);
        for (path, id, name, vendor, features) in plugins {
            for s in [path, id, name, vendor, &"1.0", &""] {
                field(&mut out, s);
            }
            number(&mut out, features.len() as u32);
            for f in *features {
                field(&mut out, f);
            }
            number(&mut out, 0);
            number(&mut out, 0);
        }
        number(&mut out, 0);
        out
    }

    /// A folder inside the build's own target directory (no user folder is touched).
    pub fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/scratch").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A helper script that prints `output` (a file beside it), whatever it is asked.
    #[cfg(unix)]
    pub fn fake_helper(dir: &Path, output: &[u8], tail: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(dir.join("out.bin"), output).unwrap();
        let helper = dir.join("helper.sh");
        std::fs::write(&helper, format!("#!/bin/sh\n{tail}\ncat \"$(dirname \"$0\")/out.bin\"\n")).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        helper
    }

    #[test]
    fn reads_the_helpers_words_and_nothing_odd() {
        let blob = encode(&[("/p/a.clap", "org.a", "Oscairn Basic Synth", "Oscairn", &["instrument"]), ("/p/a.clap", "org.b", "Chorus", "", &["audio-effect"])]);
        let got = decode(&blob).unwrap();
        assert_eq!((got.len(), got[0].id.as_str(), got[0].is_instrument(), got[1].is_instrument()), (2, "org.a", true, false));
        let names: Vec<_> = choices(got).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Basic Synth", "Chorus"], "the vendor's prefix is left off, by name");
        // Anything the C++ reader refuses: no magic, truncated, trailing bytes, a length past the end, an empty id.
        assert!(decode(b"nothing").is_none());
        assert!(decode(&blob[..blob.len() - 1]).is_none());
        let mut more = blob.clone();
        more.push(0);
        assert!(decode(&more).is_none());
        let mut huge = MAGIC.to_vec();
        number(&mut huge, 1);
        number(&mut huge, 0xFFFF_FFF0);
        assert!(decode(&huge).is_none());
        assert!(decode(&encode(&[("/p", "", "N", "", &[])])).is_none());
        // Noise before the magic is skipped, as the helper's output may carry a plugin's own prints.
        let mut noisy = b"hello\n".to_vec();
        noisy.extend(&blob);
        assert_eq!(decode(&noisy).unwrap().len(), 2);
    }

    /// A full, well-formed reply with `count` minimal plugins, so a refusal is the named count bound and
    /// not a buffer cut short.
    fn many_plugins(count: usize) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        number(&mut out, count as u32);
        for _ in 0..count {
            field(&mut out, "/p/x.clap");
            field(&mut out, "id");
            field(&mut out, "name");
            field(&mut out, "vendor");
            field(&mut out, "1.0");
            field(&mut out, "");
            number(&mut out, 0); // features
            number(&mut out, 0); // discovery
            number(&mut out, 0); // presets
        }
        number(&mut out, 0); // failures
        out
    }

    /// A full reply with one plugin carrying `features` features, discovery `discovery` and `presets` presets.
    fn one_plugin(features: u32, discovery: u32, presets: u32) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        number(&mut out, 1);
        field(&mut out, "/p/x.clap");
        field(&mut out, "id");
        field(&mut out, "name");
        field(&mut out, "vendor");
        field(&mut out, "1.0");
        field(&mut out, "");
        number(&mut out, features);
        for _ in 0..features {
            field(&mut out, "instrument");
        }
        number(&mut out, discovery);
        number(&mut out, presets);
        for _ in 0..presets {
            field(&mut out, "");
            number(&mut out, 0);
            field(&mut out, "");
            field(&mut out, "");
        }
        number(&mut out, 0); // failures
        out
    }

    /// A full reply with one plugin and `failures` failure entries.
    fn with_failures(failures: u32) -> Vec<u8> {
        let mut out = one_plugin(0, 1, 0);
        out.truncate(out.len() - 4); // drop the trailing "0 failures"
        number(&mut out, failures);
        for _ in 0..failures {
            field(&mut out, "");
            field(&mut out, "");
        }
        out
    }

    #[test]
    fn decode_refuses_out_of_range_counts() {
        // An empty reply is nothing, not a crash.
        assert!(decode(b"").is_none());
        // Each count bound is paired with a full reply at the maximum that decodes and one past it that
        // does not, so the refusal is the guard, not a truncated buffer (the earlier blobs stopped right
        // after the oversized count, so any short-tail refusal would have passed whether the guard existed).
        assert_eq!(decode(&many_plugins(4096)).unwrap().len(), 4096, "the count at the maximum decodes");
        assert!(decode(&many_plugins(4097)).is_none(), "one past the maximum is refused");
        // A feature count of 128 decodes; 129 is refused.
        assert_eq!(decode(&one_plugin(128, 1, 0)).unwrap().len(), 1);
        assert!(decode(&one_plugin(129, 1, 0)).is_none());
        // A discovery value of 0 or 1 decodes; 2 is refused.
        assert_eq!(decode(&one_plugin(0, 0, 0)).unwrap().len(), 1);
        assert_eq!(decode(&one_plugin(0, 1, 0)).unwrap().len(), 1);
        assert!(decode(&one_plugin(0, 2, 0)).is_none());
        // A preset count of 4096 decodes; 4097 is refused.
        assert_eq!(decode(&one_plugin(0, 1, 4096)).unwrap().len(), 1);
        assert!(decode(&one_plugin(0, 1, 4097)).is_none());
        // A failure count of 8192 decodes; 8193 is refused.
        assert_eq!(decode(&with_failures(8192)).unwrap().len(), 1);
        assert!(decode(&with_failures(8193)).is_none());
    }

    #[test]
    fn decode_versions_reads_each_field_and_version() {
        let blob = encode(&[("/p/楽器à.clap", "org.unicode", "Synth Naïve", "Oscairn", &["instrument"])]);
        let got = decode_versions(&blob).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, "1.0", "the version travels with its plugin");
        let p = &got[0].0;
        assert_eq!(p.path, "/p/楽器à.clap");
        assert_eq!(p.id, "org.unicode");
        assert_eq!(p.name, "Synth Naïve");
        assert_eq!(p.vendor, "Oscairn");
        assert_eq!(p.features, ["instrument"]);
        assert!(p.is_instrument());
        assert_eq!(decode(&blob).unwrap().len(), 1);
    }

    #[test]
    fn is_instrument_means_the_exact_feature() {
        let mut p = Plugin::default();
        assert!(!p.is_instrument(), "no features is not an instrument");
        p.features = vec!["instrument".into()];
        assert!(p.is_instrument());
        p.features = vec!["audio-effect".into()];
        assert!(!p.is_instrument());
        p.features = vec!["Instrument".into()];
        assert!(!p.is_instrument(), "the CLAP feature names are lowercase, matched exactly");
        p.features = vec!["audio-effect".into(), "instrument".into()];
        assert!(p.is_instrument());
    }

    #[test]
    fn choices_strip_the_vendor_prefix_and_sort_edges() {
        assert!(choices(vec![]).is_empty(), "no plugins, no menu");
        // A name without the vendor's prefix, and one shorter than prefix + space, are untouched.
        let plain = Plugin { name: "My Synth".into(), vendor: "Oscairn".into(), ..Default::default() };
        assert_eq!(choices(vec![plain.clone()])[0].name, "My Synth");
        let short = Plugin { name: "Osc".into(), vendor: "Oscairn".into(), ..Default::default() };
        assert_eq!(choices(vec![short])[0].name, "Osc", "a name no longer than vendor + space is not cut");
        // Exactly "vendor " with nothing after it is not cut either.
        let bare = Plugin { name: "Oscairn ".into(), vendor: "Oscairn".into(), ..Default::default() };
        assert_eq!(choices(vec![bare])[0].name, "Oscairn ");
        // An unsorted list comes back ordered by name; a vendor-less prefix still sorts by what shows.
        let list = vec![
            Plugin { name: "B Son".into(), vendor: "X".into(), ..Default::default() },
            Plugin { name: "A Son".into(), vendor: "X".into(), ..Default::default() },
            Plugin { name: "Oscairn Basic".into(), vendor: "Oscairn".into(), ..Default::default() },
        ];
        let got = choices(list);
        let names: Vec<_> = got.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["A Son", "B Son", "Basic"], "the vendor-prefixed name is last, cut and sorted by name");
    }

    #[test]
    #[cfg(unix)] // the helper is a shell script
    fn scans_a_folder_with_the_helper_and_survives_a_bad_one() {
        let dir = scratch("scan");
        std::fs::create_dir_all(dir.join("plugins/deep/x.clap")).unwrap();
        std::fs::write(dir.join("plugins/a.clap"), "").unwrap();
        std::fs::write(dir.join("plugins/deep/x.clap/inner.clap"), "").unwrap();
        std::fs::write(dir.join("plugins/b.lv2"), "").unwrap();
        let blob = encode(&[("/p/a.clap", "org.a", "Synth", "", &["instrument"])]);
        let helper = fake_helper(&dir, &blob, "");
        let found = scan(&dir.join("plugins"), &helper, Duration::from_secs(5));
        assert_eq!(found.len(), 3, "a.clap, the bundle x.clap (not entered), b.lv2");
        // A helper that fails, one that says nonsense and one that hangs: nothing found, no panic.
        let bad = fake_helper(&dir, &blob, "exit 1");
        assert!(scan(&dir.join("plugins"), &bad, Duration::from_secs(5)).is_empty());
        let nonsense = fake_helper(&dir, b"junk", "");
        assert!(scan(&dir.join("plugins"), &nonsense, Duration::from_secs(5)).is_empty());
        let slow = fake_helper(&dir, &blob, "sleep 5");
        let start = Instant::now();
        assert!(scan(&dir.join("plugins/a.clap"), &slow, Duration::from_millis(100)).is_empty());
        assert!(start.elapsed() < Duration::from_secs(3), "killed at the timeout");
        assert!(scan(&dir.join("plugins"), Path::new("/no/such/helper"), TIMEOUT).is_empty());
        assert!(scan(&dir.join("none"), &helper, TIMEOUT).is_empty());
    }

    #[test]
    fn newer_version_orders_numerically_and_plugin_dirs_respects_override() {
        assert!(newer_version("0.15.3", "0.15.2"));
        assert!(newer_version("0.10.0", "0.9.9"));
        assert!(!newer_version("0.15.2", "0.15.3"));
        assert!(!newer_version("0.15.2", "0.15.2"));
        assert_eq!(plugin_dirs(Some("/custom/plugins")), vec![PathBuf::from("/custom/plugins")]);
    }

    #[test]
    fn plugin_dirs_finds_native_installed_plugins_and_excludes_foreign_platforms() {
        let dir = scratch("plugin_dirs_olib");
        let current = crate::library::platform();
        let foreign = if current == "linux-arm64" { "macos-arm64" } else { "linux-arm64" };

        let clap_native = dir.join("Plugins/clap/org.oscairn.organ@0.3.2").join(&current);
        let clap_foreign = dir.join("Plugins/clap/org.oscairn.organ@0.3.2").join(foreign);
        let clap_foreign_only = dir.join("Plugins/clap/org.example.foreign@1.0.0").join(foreign);
        let lv2_native = dir.join("Plugins/lv2/org.example.synth@1.0.0").join(&current);
        let lv2_foreign = dir.join("Plugins/lv2/org.example.synth@1.0.0").join(foreign);
        for p in [&clap_native, &clap_foreign, &clap_foreign_only, &lv2_native, &lv2_foreign] {
            std::fs::create_dir_all(p).unwrap();
        }
        // An unrelated file beside plugin folders is ignored without error.
        std::fs::write(dir.join("Plugins/clap/.DS_Store"), "").unwrap();

        let dirs = plugin_dirs_in(None, Some(&dir));
        assert!(dirs.contains(&clap_native), "native CLAP package folder must be scanned: {dirs:?}");
        assert!(dirs.contains(&lv2_native), "native LV2 package folder must be scanned: {dirs:?}");
        assert!(!dirs.contains(&clap_foreign), "foreign-platform CLAP folder must be excluded: {dirs:?}");
        assert!(!dirs.contains(&clap_foreign_only), "foreign-only CLAP folder must be excluded: {dirs:?}");
        assert!(!dirs.contains(&lv2_foreign), "foreign-platform LV2 folder must be excluded: {dirs:?}");
        assert_eq!(plugin_dirs_in(Some("/custom/plugins"), Some(&dir)), vec![PathBuf::from("/custom/plugins")]);
    }

    #[test]
    #[cfg(unix)]
    fn scan_dirs_scans_native_olib_plugins_and_skips_foreign_platforms() {
        let dir = scratch("scan_olib_platforms");
        let current = crate::library::platform();
        let foreign = if current == "linux-arm64" { "macos-arm64" } else { "linux-arm64" };

        let clap_native = dir.join("Plugins/clap/org.oscairn.organ@0.3.2").join(&current);
        let clap_foreign = dir.join("Plugins/clap/org.oscairn.organ@0.3.2").join(foreign);
        let lv2_native = dir.join("Plugins/lv2/org.example.synth@1.0.0").join(&current);
        for p in [&clap_native, &clap_foreign, &lv2_native] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(clap_native.join("oscairn-organ.clap"), "").unwrap();
        std::fs::write(clap_foreign.join("oscairn-organ.clap"), "").unwrap();
        std::fs::write(lv2_native.join("synth.lv2"), "").unwrap();

        let log = dir.join("scanned.log");
        let blob = encode(&[("/p/organ.clap", "org.oscairn.organ", "Organ", "Oscairn", &["instrument"])]);
        let helper = fake_helper(&dir, &blob, &format!("printf '%s\\n' \"$2\" >> \"{}\"", log.display()));

        let dirs: Vec<PathBuf> = plugin_dirs_in(None, Some(&dir)).into_iter().filter(|d| d.starts_with(&dir)).collect();
        let found = scan_dirs(&dirs, &helper, Duration::from_secs(5));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "org.oscairn.organ");

        let scanned = std::fs::read_to_string(&log).unwrap();
        assert!(scanned.contains("oscairn-organ.clap"), "native CLAP was scanned: {scanned}");
        assert!(scanned.contains("synth.lv2"), "native LV2 was scanned: {scanned}");
        assert!(!scanned.contains(foreign), "foreign-platform binary must never be scanned: {scanned}");
    }

    #[test]
    #[cfg(unix)]
    fn plugin_dirs_skips_symlinks_in_installed_plugins() {
        use std::os::unix::fs::symlink;
        let dir = scratch("plugin_dirs_symlinks");
        let current = crate::library::platform();

        let outside = dir.join("outside");
        let outside_plat = outside.join(&current);
        std::fs::create_dir_all(&outside_plat).unwrap();
        let clap_root = dir.join("Plugins/clap");
        let pkg_dir = clap_root.join("org.example.pkg@1.0.0");
        std::fs::create_dir_all(&pkg_dir).unwrap();

        // Symlink at Plugins/clap/evil -> outside, and at Plugins/clap/pkg/<current> -> outside/<current>.
        let evil_link = clap_root.join("evil");
        let plat_link = pkg_dir.join(&current);
        symlink(&outside, &evil_link).unwrap();
        symlink(&outside_plat, &plat_link).unwrap();

        let dirs = plugin_dirs_in(None, Some(&dir));
        assert!(!dirs.contains(&evil_link.join(&current)), "symlinked package folder must be skipped: {dirs:?}");
        assert!(!dirs.contains(&plat_link), "symlinked platform folder must be skipped: {dirs:?}");
    }

    #[test]
    #[cfg(unix)]
    fn scan_filters_out_oscairn_self_plugin() {
        let dir = scratch("scan_self_filter");
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::write(dir.join("plugins/bundle.clap"), "").unwrap();
        let blob = encode(&[
            ("/p/bundle.clap", "org.oscairn.oscairn", "Oscairn", "Oscairn", &["instrument"]),
            ("/p/bundle.clap", "Org.Oscairn.Oscairn", "Oscairn Upper", "Oscairn", &["instrument"]),
            ("/p/bundle.clap", "org.oscairn.basic-synth", "Oscairn Basic Synth", "Oscairn", &["instrument"]),
        ]);
        let helper = fake_helper(&dir, &blob, "");
        let plugins_dir = dir.join("plugins");

        let from_scan = scan(&plugins_dir, &helper, TIMEOUT);
        assert_eq!(from_scan.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["org.oscairn.basic-synth"]);

        let from_dirs = scan_dirs(std::slice::from_ref(&plugins_dir), &helper, TIMEOUT);
        assert_eq!(from_dirs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["org.oscairn.basic-synth"]);

        let from_versions = scan_versions(&plugins_dir, &helper, TIMEOUT);
        assert_eq!(from_versions.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), vec!["org.oscairn.basic-synth"]);
    }
}
