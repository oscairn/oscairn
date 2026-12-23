// SPDX-License-Identifier: AGPL-3.0-or-later
//! Signing's files (RFC 0006): key files, `.sig` files and signatures in documents, ported from
//! core/control/src/signing.cpp function by function. Ed25519 itself, the keys' IDs and the
//! signed messages are the package reader's (oscairn_package::signing), which signs as
//! Monocypher does: RFC 8032 is deterministic, so the same key over the same bytes gives the same
//! signature. Both are checked against the C++ by the recorded vectors (core/control/tests/vectors/files.txt).

use crate::json::{self, quote, Value};
pub use oscairn_package::signing::{archive_message, build_message, index_message, item_message, key_id, verify, Key, Signature};
use std::path::Path;

const HEADER: &str = "oscairn-key-1\n"; // a key file: this line, then the 32-byte seed in hex

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `{"key":...,"signature":...}`, as archives and `.sig` files carry a signature.
pub fn json(s: &Signature) -> String {
    format!(r#"{{"key":{},"signature":{}}}"#, quote(&s.key), quote(&s.signature))
}

fn text(v: Option<&Value>) -> Result<String, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err("a signature without its key or signature".to_owned()),
    }
}

/// A signature's object: a key with an ID and 128 characters of signature.
pub fn signature_from(object: &Value) -> Result<Signature, String> {
    let s = Signature { key: text(object.member("key"))?, signature: text(object.member("signature"))? };
    if key_id(&s.key).is_empty() || s.signature.len() != 128 {
        return Err("a malformed signature".to_owned());
    }
    Ok(s)
}

/// The signatures in a list (none for an absent one), at most 64.
pub fn signatures(list: Option<&Value>) -> Result<Vec<Signature>, String> {
    let Some(list) = list else { return Ok(Vec::new()) };
    let Value::Array(items) = list else { return Err("signatures that are not a list".to_owned()) };
    let mut out = Vec::new();
    for (n, e) in items.iter().enumerate() {
        if n >= 64 {
            return Err("too many signatures".to_owned());
        }
        out.push(signature_from(e)?);
    }
    Ok(out)
}

/// A `.sig` file's signatures: none when there is no such file; a malformed one is refused.
pub fn read_signatures(file: &Path) -> Result<Vec<Signature>, String> {
    let Ok(meta) = std::fs::metadata(file) else { return Ok(Vec::new()) };
    if !meta.is_file() {
        return Ok(Vec::new());
    }
    if meta.len() > 64 * 1024 {
        return Err(format!("a signature file too large: {}", file.display()));
    }
    let bytes = super::info::read_bounded(file, 64 * 1024)?;
    let not = || format!("not a signature file: {}", file.display());
    if json::preflight(&bytes, 4).is_some() {
        return Err(not());
    }
    let doc = json::parse(&bytes).ok_or_else(not)?;
    signatures(Some(&doc))
}

/// A `.sig` file: the list, written beside it first and moved over it.
pub fn write_signatures(file: &Path, list: &[Signature]) -> Result<(), String> {
    let text = format!("[{}]\n", list.iter().map(json).collect::<Vec<_>>().join(","));
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let partial = file.parent().unwrap_or(Path::new("")).join(format!(".{name}.partial"));
    std::fs::write(&partial, text).map_err(|_| format!("cannot write {}", file.display()))?;
    std::fs::rename(&partial, file).map_err(|e| format!("cannot write {}: {e}", file.display()))
}

/// A file only this user may read and write, made new: none when it cannot be made (it may exist
/// already), else whether all of `bytes` were written.
pub fn write_private_file(file: &Path, bytes: &[u8]) -> Option<bool> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file).ok()?;
        Some(f.write_all(bytes).is_ok())
    }
    #[cfg(windows)]
    {
        crate::sys::write_private_file(file, bytes)
    }
}

/// A new key in `file`, which must not exist, readable and writable only by the user.
pub fn make_key(file: &Path) -> Result<Key, String> {
    let mut seed = [0u8; 32];
    random(&mut seed).map_err(|_| "no source of randomness for a key".to_owned())?;
    let contents = format!("{HEADER}{}\n", hex(&seed));
    let key = Key::from_seed(&seed);
    if let Some(folder) = file.parent().filter(|f| !f.as_os_str().is_empty()) {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    match write_private_file(file, contents.as_bytes()) {
        None => Err(format!("cannot make the key {} (it may exist already)", file.display())),
        Some(false) => {
            let _ = std::fs::remove_file(file);
            Err(format!("cannot write the key {}", file.display()))
        }
        Some(true) => Ok(key),
    }
}

fn random(seed: &mut [u8; 32]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(seed)
    }
    #[cfg(windows)]
    {
        crate::sys::random(seed)
    }
}

/// Whether only this user may read the file (POSIX: no bits for group and others; Windows: its DACL).
fn private(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(file).is_ok_and(|m| m.permissions().mode() & 0o077 == 0)
    }
    #[cfg(windows)]
    {
        crate::sys::private_file(file)
    }
}

/// A key from its file; refused when the file can be read by anyone but the user.
pub fn load_key(file: &Path) -> Result<Key, String> {
    if !std::fs::metadata(file).is_ok_and(|m| m.is_file()) {
        return Err(format!("no key {}", file.display()));
    }
    if !private(file) {
        return Err(if cfg!(windows) {
            format!("the key {} can be read by others; make it readable only by you (its permissions: you and SYSTEM only)", file.display())
        } else {
            format!("the key {} can be read by others; make it readable only by you (chmod 600)", file.display())
        });
    }
    use std::io::Read;
    let mut contents = Vec::new();
    let _ = std::fs::File::open(file).and_then(|f| f.take(256).read_to_end(&mut contents));
    let seed = contents
        .strip_prefix(HEADER.as_bytes())
        .and_then(|rest| rest.get(..64))
        .and_then(|h| std::str::from_utf8(h).ok())
        .and_then(oscairn_package::signing::unhex::<32>);
    seed.map(|s| Key::from_seed(&s)).ok_or_else(|| format!("not an Oscairn key: {}", file.display()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_made_private_loads_as_made_and_is_not_made_twice() {
        let folder = std::env::temp_dir().join(format!("oscairn-signing-{}", std::process::id()));
        let file = folder.join("Keys/mine.key");
        let made = make_key(&file).unwrap();
        assert!(private(&file));
        assert_eq!(load_key(&file).unwrap().public_key(), made.public_key());
        assert!(make_key(&file).err().unwrap_or_default().contains("it may exist already"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
            assert!(load_key(&file).err().unwrap_or_default().contains("can be read by others"));
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    #[allow(clippy::indexing_slicing)]
    fn a_key_id_is_the_hash_of_its_bytes_and_each_purpose_has_its_own_message() {
        use oscairn_package::signing::{archive_message, build_message, index_message, item_message, key_id, verify};
        let key = Key::from_seed(&oscairn_package::signing::unhex::<32>("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60").unwrap());
        assert_eq!(key.public_key(), "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        assert_eq!(key_id(&key.public_key()), "21fe31dfa154a261");
        assert_eq!(key_id("xyz"), "", "a malformed key has no ID");

        let build = build_message("clap", "com.example.synth", "1.0", "macos-arm64", &"a".repeat(64));
        assert_eq!(build[..16], *b"oscairn-build-1\0");
        assert_eq!(archive_message(b"{}"), b"oscairn-archive-1\0{}");
        assert_eq!(item_message("ab"), b"oscairn-item-1\0ab");
        assert_eq!(index_message(b"{}"), b"oscairn-index-1\0{}");

        let other = Key::from_seed(&[7; 32]);
        let s = key.sign(&build);
        assert!(verify(&s, &build), "a build signature verifies");
        assert!(!verify(&s, &build_message("clap", "com.example.synth", "1.1", "macos-arm64", &"a".repeat(64))), "not for another version");
        assert!(!verify(&Signature { key: other.public_key(), signature: s.signature.clone() }, &build), "not under another key");
        let item = key.sign(&item_message(&"a".repeat(64)));
        assert!(!verify(&item, &archive_message("a".repeat(64).as_bytes())), "an item signature does not pass as an archive's");
        let file = key.sign(&index_message(b"{}"));
        assert!(!verify(&file, &archive_message(b"{}")), "a repository file's signature does not pass as an archive's");

        let folder = std::env::temp_dir().join(format!("oscairn-sigfile-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let sig = folder.join("Synth.clap.sig");
        write_signatures(&sig, &[s.clone(), item.clone()]).unwrap();
        assert_eq!(read_signatures(&sig).unwrap(), [s, item], "a .sig file round-trips");
        assert!(read_signatures(&folder.join("none.sig")).unwrap().is_empty(), "no .sig file is no signatures");
        std::fs::write(folder.join("bad.sig"), r#"[{"key":"00","signature":"11"}]"#).unwrap();
        assert!(read_signatures(&folder.join("bad.sig")).is_err(), "a malformed .sig file is refused");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
