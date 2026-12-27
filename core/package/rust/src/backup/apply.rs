// SPDX-License-Identifier: AGPL-3.0-or-later
//! Moving a staged restore (restore.rs) into place, at the engine's start, before the library or any settings are read.
//! Every step is a rename or a file replaced whole and takes its source out of the stage, so a start cut short is finished by
//! the next. Nothing the user made is overwritten: an item, take or key that differs from the one here is kept beside it.
//! `ready.json`'s `settings` decides only for settings, themes and app data.
use super::restore::{discard, STAGE};
use super::*;
use std::collections::HashMap;

/// What a start found staged: what to say in the log, and the sample packs and waveforms, still in the stage, for the
/// engine's sample store to verify and take in before `finish`.
#[derive(Debug, Default, PartialEq)]
pub struct Applied {
    pub notes: Vec<String>,
    pub packs: Vec<PathBuf>,
    pub waveforms: Vec<PathBuf>,
}

/// None: nothing is staged. A stage without its mark, from a restore cut short, is removed.
pub fn apply(home: &Path, config: Option<&Path>) -> Option<Applied> {
    let stage = home.join(STAGE);
    if fs::symlink_metadata(&stage).is_err() {
        return None;
    }
    let Some(ready) = read_json(&stage.join("ready.json"), 4096) else {
        let _ = discard(&stage);
        return None;
    };
    let a = Apply { from: stage.join("files"), old: stage.join("replaced"), home, config, replace: ready.get("settings") == Some(&true.into()) };
    let mut out = Applied::default();
    a.settings(&mut out.notes);
    a.app_data(&mut out.notes);
    for theme in a.units("themes") {
        if let Some(config) = config {
            a.place(&theme, &config.join("themes"), &mut out.notes);
        }
    }
    a.items(&mut out.notes);
    for take in a.units("recordings") {
        a.beside(&take, &home.join("recordings"), &mut out.notes);
    }
    for folder in a.units("assets/user") {
        for file in children(&folder) {
            let to = home.join("assets/user").join(folder.file_name().unwrap_or_default()).join(file.file_name().unwrap_or_default());
            if fs::symlink_metadata(&to).is_err() {
                note(rename(&file, &to), &mut out.notes);
            }
        }
    }
    note(a.user_samples(), &mut out.notes);
    for key in a.units("Keys") {
        a.beside(&key, &home.join("Keys"), &mut out.notes);
    }
    if fs::symlink_metadata(stage.join(WANTED)).is_ok() {
        note(rename(&stage.join(WANTED), &home.join(WANTED)), &mut out.notes);
    }
    out.packs = a.units("assets/samples");
    out.waveforms = a.units("assets/waveforms");
    sync_all();
    Some(out)
}

/// The restore is in place: its stage goes.
pub fn finish(home: &Path) -> Result<()> {
    sync_all();
    discard(&home.join(STAGE))
}

fn note<T>(result: Result<T>, notes: &mut Vec<String>) {
    if let Err(e) = result {
        notes.push(format!("not restored: {e}"));
    }
}

/// The entries of a folder, in name order; none when it is not there.
fn children(folder: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).collect();
    out.sort();
    out
}

fn rename(from: &Path, to: &Path) -> Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder).map_err(io(folder))?;
    }
    fs::rename(from, to).map_err(io(to))
}

/// Whether two files, or two folders by every file in them, are the same. What cannot be read is not.
fn same(a: &Path, b: &Path) -> bool {
    let (Some(files), Some(others)) = (sizes(a), sizes(b)) else { return false };
    let hash = |root: &Path, f: &str| crate::write::sha256_file(&if f.is_empty() { root.to_owned() } else { root.join(f) }).ok();
    files == others && files.iter().all(|(f, _)| hash(a, f).is_some_and(|sha| hash(b, f) == Some(sha)))
}

/// `folder/name`, then with numbers after its stem: "Lead 2.oscairn", "mine-2.key" (a key's name has no space).
fn numbered(folder: &Path, name: &str) -> impl Iterator<Item = PathBuf> {
    let kind = name.rsplit_once('.').filter(|(_, suffix)| suffix.bytes().all(|c| c.is_ascii_lowercase()));
    let (stem, dot, suffix) = kind.map_or((name, "", ""), |(stem, suffix)| (stem, ".", suffix));
    let gap = if suffix == "key" { '-' } else { ' ' };
    let (folder, name, stem, end) = (folder.to_owned(), name.to_owned(), format!("{stem}{gap}"), format!("{dot}{suffix}"));
    (1u32..).map(move |n| folder.join(if n < 2 { name.clone() } else { format!("{stem}{n}{end}") }))
}

/// The first of those names that is not taken.
fn free(folder: &Path, name: &str) -> PathBuf {
    numbered(folder, name).find(|p| fs::symlink_metadata(p).is_err()).unwrap_or_else(|| folder.join(name))
}

/// An item's document and the ID in it: the JSON file in its folder with an `info.id`.
fn document(item: &Path) -> Option<(PathBuf, String)> {
    children(item).into_iter().filter(|f| f.extension().is_some_and(|e| e == "json")).find_map(|f| {
        let id = text(read_json(&f, 16 << 20)?.get("info")?, "id");
        (!id.is_empty()).then_some((f, id))
    })
}

struct Apply<'a> {
    from: PathBuf,
    /// Where a folder that is replaced waits, to be deleted with the stage.
    old: PathBuf,
    home: &'a Path,
    config: Option<&'a Path>,
    replace: bool,
}

impl Apply<'_> {
    fn units(&self, root: &str) -> Vec<PathBuf> {
        children(&self.from.join(root))
    }

    /// A folder of settings or app data: placed when there is none, else in place of the one here when settings are replaced.
    fn place(&self, from: &Path, into: &Path, notes: &mut Vec<String>) {
        let Some(name) = from.file_name() else { return };
        let to = into.join(name);
        if fs::read_dir(&to).is_ok_and(|mut d| d.next().is_some()) {
            if !self.replace {
                return;
            }
            let aside = free(&self.old, &name.to_string_lossy());
            if let Err(e) = rename(&to, &aside) {
                return note(Err::<(), _>(e), notes);
            }
        }
        let _ = fs::remove_dir(&to); // an empty one
        note(rename(from, &to), notes);
    }

    /// What the user made: dropped when the same is here, else put beside what has its name.
    fn beside(&self, from: &Path, into: &Path, notes: &mut Vec<String>) {
        let name = from.file_name().unwrap_or_default().to_string_lossy();
        for to in numbered(into, &name) {
            if fs::symlink_metadata(&to).is_err() {
                return note(rename(from, &to), notes);
            }
            if same(from, &to) {
                return;
            }
        }
    }

    fn settings(&self, notes: &mut Vec<String>) {
        for from in self.units("Settings") {
            let name = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if let Some((_, at)) = MERGED_SETTINGS.iter().find(|m| m.0 == name) {
                note(self.merge(&name, &from, &self.home.join(at)), notes);
                continue;
            }
            let Some(folder) = (if DATA_SETTINGS.contains(&name.as_str()) { Some(self.home) } else { self.config }) else { continue };
            let to = folder.join(&name);
            // The UI may take its own settings first (ui/src/settings.rs): gone from the stage is done.
            if (self.replace || fs::symlink_metadata(&to).is_err()) && from.exists() {
                note(rename(&from, &to), notes);
            }
        }
    }

    /// The backup's entries added to the file here.
    fn merge(&self, name: &str, from: &Path, to: &Path) -> Result<()> {
        let theirs = read_json(from, MAX_SETTING).ok_or_else(|| Error::Failed(format!("the backup's {name} is damaged")))?;
        let mut ours = if fs::symlink_metadata(to).is_ok() {
            read_json(to, 16 << 20).filter(Value::is_object).ok_or_else(|| Error::Failed(format!("{} is damaged, so nothing is added to it", to.display())))?
        } else {
            json!({})
        };
        match name {
            "user.json" => user(&mut ours, &theirs, self.replace),
            "trust.json" => trust(&mut ours, &theirs),
            _ => repositories(&mut ours, &theirs, self.replace),
        }
        write_atomically(to, format!("{ours}\n").as_bytes())
    }

    /// An app's data with whose it is, so another publisher's app of the same ID does not get it (#710).
    fn app_data(&self, notes: &mut Vec<String>) {
        for from in self.units("AppData") {
            let id = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let to = self.home.join("AppData").join(&id);
            if !self.replace && fs::read_dir(&to).is_ok_and(|mut d| d.next().is_some()) {
                continue;
            }
            let owner = Path::new("AppOwners").join(id.to_ascii_lowercase());
            if fs::symlink_metadata(self.from.join(&owner)).is_ok() {
                if let Err(e) = rename(&self.from.join(&owner), &self.home.join(&owner)) {
                    note(Err::<(), _>(e), notes);
                    continue;
                }
            }
            self.place(&from, &self.home.join("AppData"), notes);
        }
    }

    fn items(&self, notes: &mut Vec<String>) {
        let mut roots: Vec<String> = ["Performances", "Sounds", "Setlists"].map(str::to_owned).to_vec();
        roots.extend(self.units("Items").iter().map(|t| format!("Items/{}", t.file_name().unwrap_or_default().to_string_lossy())));
        for root in roots {
            let staged = self.units(&root);
            if staged.is_empty() {
                continue;
            }
            let into = self.home.join(&root);
            let mut here: HashMap<String, Vec<PathBuf>> = HashMap::new();
            for item in children(&into) {
                if let Some((_, id)) = document(&item) {
                    here.entry(id).or_default().push(item);
                }
            }
            'staged: for item in staged {
                let own = item.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let mut name = own.clone();
                while let Some((file, id, twins)) = document(&item).and_then(|(file, id)| here.get(&id).map(|twins| (file, id, twins))) {
                    if twins.iter().any(|t| same(&item, t)) {
                        continue 'staged;
                    }
                    // It changed here since the backup. The library shows one item of an ID, so this one gets its own, which
                    // comes from its contents: the same backup restored again finds this copy here.
                    name = own.rsplit_once('.').map_or(format!("{own} restored"), |(stem, suffix)| format!("{stem} restored.{suffix}"));
                    if let Err(e) = restored_copy(&file, &id) {
                        note(Err::<(), _>(e), notes);
                        break;
                    }
                }
                note(rename(&item, &free(&into, &name)), notes);
            }
        }
    }

    /// The sample store finds the user's samples by its own list of libraries: a folder restored before any was imported.
    fn user_samples(&self) -> Result<()> {
        let (folder, file) = (self.home.join("assets/user"), self.home.join("assets/libraries.tsv"));
        let mut lines = match fs::read_to_string(&file) {
            Ok(lines) => lines,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(io(&file)(e)),
        };
        if !folder.is_dir() || lines.lines().any(|l| l.starts_with("user\t")) {
            return Ok(());
        }
        lines += &format!("user\t\t{}\tUser library\n", folder.display());
        write_atomically(&file, lines.as_bytes())
    }
}

/// The item's document with an ID of its own and "(restored)" after its name, the rest of its bytes as they are: its content
/// hash is over them (library.cpp's infoJson writes `info` so).
fn restored_copy(file: &Path, id: &str) -> Result<()> {
    let document = fs::read_to_string(file).map_err(io(file))?;
    let quoted = |s: &str| Value::from(s).to_string();
    let at = format!(",\"info\":{{\"id\":{},\"name\":", quoted(id));
    let Some((before, after)) = document.split_once(&at) else {
        return Err(Error::Failed(format!(
            "{} has the ID of another item here and an unknown layout; it is kept, and the library lists only one of them",
            file.display()
        )));
    };
    // The name's own text, up to its closing quote.
    let mut names = serde_json::Deserializer::from_str(after).into_iter::<Value>();
    let (name, length) = match names.next() {
        Some(Ok(Value::String(name))) => (name, names.byte_offset()),
        _ => return Err(Error::Failed(format!("{} has no name", file.display()))),
    };
    let renamed: String = name.chars().take(60).chain(" (restored)".chars()).collect();
    let text = format!(
        "{before},\"info\":{{\"id\":{},\"name\":{}{}",
        quoted(crate::sha256(document.as_bytes()).get(..16).unwrap_or_default()),
        quoted(&renamed),
        after.get(length..).unwrap_or_default()
    );
    write_atomically(file, text.as_bytes())
}

/// Adds the strings of `theirs[key]` that `ours[key]` lacks, after them.
fn union(ours: &mut Value, theirs: &Value, key: &str, wanted: impl Fn(&str) -> bool) {
    let mut out: Vec<Value> = list(ours, key).cloned().collect();
    let had: HashSet<String> = out.iter().filter_map(Value::as_str).map(str::to_owned).collect();
    out.extend(list(theirs, key).filter(|v| v.as_str().is_some_and(|s| !had.contains(s) && wanted(s))).cloned());
    ours[key] = out.into();
}

/// Adds the members of `theirs[key]` that pass `wanted`, over the ones here when `replace`.
fn members(ours: &mut Value, theirs: &Value, key: &str, replace: bool, wanted: impl Fn(&Value) -> bool) {
    let mut out = ours.get(key).and_then(Value::as_object).cloned().unwrap_or_default();
    for (k, v) in theirs.get(key).and_then(Value::as_object).into_iter().flatten().filter(|(_, v)| wanted(v)) {
        if replace || !out.contains_key(k) {
            out.insert(k.clone(), v.clone());
        }
    }
    ours[key] = out.into();
}

/// Favorites, recent items, tags and the folders used in place that are here.
fn user(ours: &mut Value, theirs: &Value, replace: bool) {
    for key in ["favorites", "recent", "hiddenTags"] {
        union(ours, theirs, key, |_| true);
    }
    union(ours, theirs, "folders", |f| Path::new(f).is_absolute() && Path::new(f).is_dir());
    members(ours, theirs, "tagColors", replace, Value::is_string);
}

/// The user's trusted keys. A key either side revoked stays revoked.
pub(super) fn trust(ours: &mut Value, theirs: &Value) {
    let mut keys: Vec<Value> = list(ours, "keys").cloned().collect();
    let mut at: HashMap<String, usize> = HashMap::new(); // the first of a key, as a search from the start finds it
    for (i, k) in keys.iter().enumerate() {
        at.entry(text(k, "key")).or_insert(i);
    }
    for k in list(theirs, "keys") {
        let (key, name) = (text(k, "key"), text(k, "name"));
        if !trusted_entry(k) {
            continue;
        }
        let revoked = k["revoked"] == true;
        if let Some(known) = at.get(&key).and_then(|&i| keys.get_mut(i)) {
            if revoked {
                known["revoked"] = true.into();
            }
            continue;
        }
        at.insert(key.clone(), keys.len());
        keys.push(json!({"key": key, "name": name, "scope": scope(k), "revoked": revoked}));
    }
    *ours = json!({"format": "oscairn.trust", "version": 1, "keys": keys});
}

/// A trusted key of a backup's trust.json that `trust` takes.
pub(super) fn trusted_entry(k: &Value) -> bool {
    let name = text(k, "name");
    !crate::signing::key_id(&text(k, "key")).is_empty() && !name.is_empty() && name.len() <= 256 && !name.chars().any(crate::rules::is_hidden_or_format)
}

/// The scopes `trust` keeps of a key: only those a device knows.
pub(super) fn scope(k: &Value) -> Vec<&str> {
    list(k, "scope").filter_map(Value::as_str).filter(|s| ["apps", "content", "plugins", "repositories"].contains(s)).collect()
}

/// A repository of a backup's repositories.json that `repositories` takes: an address as a device's own checks take it
/// (oscairn-control's `files::packages::checked`), a name of at most 256 bytes and a root key.
pub(super) fn added_entry(r: &Value) -> bool {
    let a = text(r, "address");
    let host = a.strip_prefix("https://").or_else(|| a.strip_prefix("http://"));
    let place = host.map_or_else(|| Path::new(&a).is_absolute(), |h| !h.trim_end_matches('/').is_empty());
    let a = if host.is_some() { a.trim_end_matches('/') } else { a.as_str() };
    place && a.len() <= 4096 && !a.bytes().any(|c| c < 0x20) && text(r, "name").len() <= 256 && !crate::signing::key_id(&text(r, "key")).is_empty()
}

/// The repositories the user added and which are on. Not `seen`: a serial taken from a file could stop every later update.
pub(super) fn repositories(ours: &mut Value, theirs: &Value, replace: bool) {
    let mut added: Vec<Value> = list(ours, "added").cloned().collect();
    let mut had: HashSet<String> = added.iter().map(|a| text(a, "address")).collect();
    for r in list(theirs, "added") {
        let (address, name, key) = (text(r, "address"), text(r, "name"), text(r, "key"));
        if added_entry(r) && had.insert(address.clone()) {
            added.push(json!({"address": address, "name": name, "key": key}));
        }
    }
    ours["format"] = "oscairn.repositories".into();
    ours["version"] = 2.into();
    ours["added"] = added.into();
    if !ours["seen"].is_object() {
        ours["seen"] = json!({});
    }
    members(ours, theirs, "enabled", replace, Value::is_boolean);
}
