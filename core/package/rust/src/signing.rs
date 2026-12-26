// SPDX-License-Identifier: AGPL-3.0-or-later
//! Package signatures (RFC 0006): Ed25519 over domain-separated messages, as core/control's
//! signing.cpp. From the #24 experiment, with signing for the tools.
use crate::json::{Obj, Value};
use crate::{hex, refused, Result};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

/// A signer's public key and the signature, lowercase hex (64 and 128 digits).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub key: String,
    pub signature: String,
}

/// The official repository's key (core/control/src/packages.cpp's `official`): the only key that signs Oscairn's own
/// apps, whose IDs begin `oscairn.`.
pub const OFFICIAL_KEY: &str = "6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841";

/// Exactly N bytes from 2N lowercase hex digits.
pub fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; N];
    for (byte, pair) in out.iter_mut().zip(digits.chunks_exact(2)) {
        if let [hi, lo] = *pair {
            *byte = digit(hi)? << 4 | digit(lo)?;
        }
    }
    Some(out)
}

/// A key's ID: the first 16 hex digits of the SHA-256 of its 32 bytes; empty for a malformed key.
pub fn key_id(public_key: &str) -> String {
    match unhex::<32>(public_key) {
        Some(raw) => hex(&Sha256::digest(raw)).chars().take(16).collect(),
        None => String::new(),
    }
}

/// Monocypher's crypto_ed25519_check: cofactorless, S below the group order. `verify_strict`
/// also refuses small-order keys and R, which no honest signer makes.
pub fn verify(s: &Signature, message: &[u8]) -> bool {
    let (Some(key), Some(sig)) = (unhex::<32>(&s.key), unhex::<64>(&s.signature)) else { return false };
    let Ok(key) = VerifyingKey::from_bytes(&key) else { return false };
    key.verify_strict(message, &ed25519_dalek::Signature::from_bytes(&sig)).is_ok()
}

/// Random bytes from the system.
#[cfg(unix)]
pub fn random(bytes: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(bytes)
}
#[cfg(windows)]
pub use oscairn_private_file::random;

/// A new file only its owner can read or write, with `bytes` in it: None when it cannot be made (it may exist), else
/// whether everything was written.
#[cfg(unix)]
pub fn write_private_file(file: &std::path::Path, bytes: &[u8]) -> Option<bool> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file).ok()?;
    // On the drive, its name in the folder too: what a new key signs is worth nothing without it.
    let folder = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    Some(f.write_all(bytes).and_then(|()| flush(&f, file)).and_then(|()| flush(&std::fs::File::open(folder)?, folder)).is_ok())
}
#[cfg(unix)]
fn flush(f: &std::fs::File, _path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(test)]
    tests::FLUSHED.with(|s| s.borrow_mut().push(_path.to_path_buf()));
    f.sync_all()
}
#[cfg(windows)]
pub use oscairn_private_file::write_private_file;

/// A private key, from its 32-byte seed as an Oscairn key file holds it.
pub struct Key(SigningKey);

impl Key {
    pub fn from_seed(seed: &[u8; 32]) -> Key {
        Key(SigningKey::from_bytes(seed))
    }
    pub fn public_key(&self) -> String {
        hex(self.0.verifying_key().as_bytes())
    }
    pub fn sign(&self, message: &[u8]) -> Signature {
        Signature { key: self.public_key(), signature: hex(&self.0.sign(message).to_bytes()) }
    }
}

pub fn build_message(format: &str, id: &str, version: &str, platform: &str, digest: &str) -> Vec<u8> {
    let mut m = b"oscairn-build-1\0".to_vec();
    for part in [format, id, version, platform, digest] {
        m.extend_from_slice(part.as_bytes());
        m.push(0);
    }
    m
}
/// An app's build (RFC 0006, "App signature"): `oscairn-app-1\0` + its ID, version, platform and digest, each
/// NUL-terminated. The platform is signed as a plugin build's is: the digest holds the files, not which platform they
/// are for, and one platform's build relabeled as another's would otherwise still verify.
pub fn app_message(id: &str, version: &str, platform: &str, digest: &str) -> Vec<u8> {
    let mut m = b"oscairn-app-1\0".to_vec();
    for part in [id, version, platform, digest] {
        m.extend_from_slice(part.as_bytes());
        m.push(0);
    }
    m
}
pub fn archive_message(manifest: &[u8]) -> Vec<u8> {
    [b"oscairn-archive-1\0".as_slice(), manifest].concat()
}
/// A system update's manifest (RFC 0028): apart from a package's, so neither's signature is ever the other's.
pub fn update_message(manifest: &[u8]) -> Vec<u8> {
    [b"oscairn-update-1\0".as_slice(), manifest].concat()
}
pub fn item_message(content_hash: &str) -> Vec<u8> {
    [b"oscairn-item-1\0".as_slice(), content_hash.as_bytes()].concat()
}
/// A repository's file (its root, or its index key), as `oscairn-sign file` signs it.
pub fn index_message(file: &[u8]) -> Vec<u8> {
    [b"oscairn-index-1\0".as_slice(), file].concat()
}

/// A signature file's text (a build's `.sig`, a repository file's signature): a list of signatures.
pub fn signature_file(bytes: &[u8]) -> Result<Vec<Signature>> {
    let v = crate::json::parse(bytes, 4).map_err(|_| refused("not a signature file"))?;
    if !matches!(v, Value::Array(_)) {
        return Err(refused("not a signature file"));
    }
    signatures(Some(&v))
}

/// `{key, signature}`: a well-formed key (it has an ID) and a 128-digit signature.
pub fn signature_from(v: &Value) -> Result<Signature> {
    let o = Obj::new(v, "a signature", &["key", "signature"])?;
    let s = Signature { key: o.str("key")?.to_owned(), signature: o.str("signature")?.to_owned() };
    if key_id(&s.key).is_empty() || unhex::<64>(&s.signature).is_none() {
        return Err(refused("a malformed signature"));
    }
    Ok(s)
}

/// A list of at most 64 signatures; none when absent.
pub fn signatures(list: Option<&Value>) -> Result<Vec<Signature>> {
    match list {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() > 64 => Err(refused("too many signatures")),
        Some(Value::Array(items)) => items.iter().map(signature_from).collect(),
        Some(_) => Err(refused("signatures that are not a list")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local!(pub(super) static FLUSHED: std::cell::RefCell<Vec<std::path::PathBuf>> = const { std::cell::RefCell::new(Vec::new()) });

    #[cfg(unix)]
    #[test]
    fn a_new_key_file_is_on_the_drive_and_its_name_too() {
        let folder = std::env::temp_dir().join(format!("oscairn-key-flush-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap_or_default();
        let file = folder.join("mine.key");
        assert_eq!(write_private_file(&file, b"seed"), Some(true));
        assert_eq!(FLUSHED.take(), [file.clone(), folder.clone()]);
        assert_eq!(std::fs::read(&file).unwrap_or_default(), b"seed");
        assert_eq!(write_private_file(&file, b"other"), None, "never over one that is there");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn rfc8032_test_1() {
        // RFC 8032 section 7.1, test 1: the empty message, signed and checked.
        let seed = unhex::<32>("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60").unwrap_or_default();
        let key = Key::from_seed(&seed);
        let s = key.sign(b"");
        assert_eq!(s.key, "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        assert_eq!(
            s.signature,
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        );
        assert!(verify(&s, b""));
        assert!(!verify(&s, b"x"));
        assert_eq!(key_id(&s.key).len(), 16);
        assert!(key_id(&s.key.to_uppercase()).is_empty());
        assert!(!verify(&Signature { signature: s.signature.to_uppercase(), ..s.clone() }, b""));
    }
}
