// SPDX-License-Identifier: AGPL-3.0-or-later
//! App manifests from hosts/common/AppManifest.{h,cpp}.

use crate::json;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub action: Vec<u8>,
    pub name: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppManifest {
    pub id: Vec<u8>,
    pub name: Vec<u8>,
    pub version: Vec<u8>,
    pub folder: PathBuf,
    pub executable: PathBuf,
    pub offers: Vec<Offer>,
    pub asks: Vec<Vec<u8>>,
    pub reserve: u64,
    pub maximum: u64,
    pub permissions: Vec<Vec<u8>>,
}

pub type Error = Vec<u8>;

fn error(text: &str) -> Error {
    text.as_bytes().to_vec()
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().to_string_lossy().as_bytes().to_vec()
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

fn named(text: &[u8]) -> bool {
    // AppManifest.cpp:18-22; the allowed alphabet is ASCII, so the C++ character count is the byte count.
    !text.is_empty() && text.len() <= 128 && text.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

fn blank(text: &[u8]) -> bool {
    text.iter().all(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n'))
}

/// The platform name used by core/control/src/package.cpp:160-175.
pub fn platform() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    };
    let cpu = if cfg!(any(target_arch = "aarch64", target_arch = "arm")) {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "other"
    };
    format!("{os}-{cpu}")
}

/// Read `app.json` in `folder`; errors are the C++ reader's raw message bytes.
pub fn read_app_manifest(folder: &Path) -> Result<AppManifest, Error> {
    let file = folder.join("app.json");
    if !file.is_file() {
        let mut message = b"no app.json in ".to_vec();
        message.extend_from_slice(&path_bytes(folder));
        return Err(message);
    }
    // AppManifest.cpp:31: 256 KiB, and the comparison is strictly greater than the limit.
    if std::fs::metadata(&file).map_or(u64::MAX, |metadata| metadata.len()) > 256 * 1024 {
        return Err(error("app.json is too large"));
    }
    let input = std::fs::read(&file).unwrap_or_default();
    let Ok(doc) = json::parse(&input) else {
        return Err(error("app.json is not a JSON object"));
    };
    if !doc.is_object() {
        return Err(error("app.json is not a JSON object"));
    }
    if !doc.get("format").is_string() || doc.get("format").to_bytes() != b"oscairn.app" || !doc.get("version").is_int() || doc.get("version").as_int() != 1 {
        return Err(error("app.json is not a version 1 app manifest"));
    }
    let id = doc.get("id").to_bytes();
    let name = doc.get("name").to_bytes();
    if !doc.get("id").is_string() || !named(&id) {
        return Err(error("an app's id is 1 to 128 letters, digits, dots, hyphens and underscores"));
    }
    let name_length = name.iter().filter(|c| (**c & 0xc0) != 0x80).count();
    if !doc.get("name").is_string() || blank(&name) || name_length > 64 {
        return Err(error("an app's name is 1 to 64 characters"));
    }
    let mut manifest = AppManifest {
        id,
        name,
        version: doc.get("appVersion").to_bytes(),
        folder: folder.to_path_buf(),
        executable: PathBuf::new(),
        offers: Vec::new(),
        asks: Vec::new(),
        reserve: 0,
        maximum: 0,
        permissions: Vec::new(),
    };
    if doc.get("builds").is_object() {
        let build = doc.get("builds").get(&platform()).to_bytes();
        if !build.is_empty() {
            let build_path = path_from_bytes(&build);
            // AppManifest.cpp:47: no absolute paths, leading '~', or '..' anywhere in the string. Nor "/a" and "C:a", which
            // are not absolute on Windows but leave the folder too.
            let rooted = matches!(build_path.components().next(), Some(Component::Prefix(_) | Component::RootDir));
            if rooted || build.first() == Some(&b'~') || build.windows(2).any(|pair| pair == b"..") {
                return Err(error("an app's build is a path within its folder"));
            }
            manifest.executable = folder.join(build_path);
        }
    }
    for offer in doc.get("offers").items() {
        let action = offer.get("action").to_bytes();
        if !named(&action) {
            return Err(error("an offer names its action"));
        }
        manifest.offers.push(Offer { action, name: offer.get("name").to_bytes() });
    }
    for ask in doc.get("asks").items() {
        let ask = ask.to_bytes();
        if named(&ask) {
            manifest.asks.push(ask);
        }
    }
    for permission in doc.get("permissions").items() {
        manifest.permissions.push(permission.to_bytes());
    }
    let memory = doc.get("memory");
    if memory.get("reserve").is_int() {
        manifest.reserve = memory.get("reserve").as_int().max(0) as u64;
    }
    if memory.get("max").is_int() {
        manifest.maximum = memory.get("max").as_int().max(0) as u64;
    }
    Ok(manifest)
}

/// Find readable app folders, sorted by ID. Invalid manifests are reported on stderr like findApps.
pub fn find_apps(folder: &Path) -> Vec<AppManifest> {
    use std::io::Write as _;
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return out;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            break;
        };
        let child = entry.path();
        if !child.is_dir() || !child.join("app.json").is_file() {
            continue;
        }
        match read_app_manifest(&child) {
            Ok(manifest) => out.push(manifest),
            Err(message) => {
                let mut line = b"oscairn: the app in ".to_vec();
                line.extend_from_slice(&path_bytes(&child));
                line.extend_from_slice(b": ");
                line.extend_from_slice(&message);
                line.push(b'\n');
                let _ = std::io::stderr().write_all(&line);
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Apps/ beside this program, else share/oscairn/apps beside its parent folder.
pub fn apps_folder() -> PathBuf {
    let binary = crate::executable::executable_file();
    let binary = binary.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
    if binary.join("Apps").is_dir() {
        binary.join("Apps")
    } else {
        binary.parent().unwrap_or_else(|| Path::new("")).join("share/oscairn/apps")
    }
}
