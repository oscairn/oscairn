// SPDX-License-Identifier: AGPL-3.0-or-later
//! The blobs of an encrypted backup (RFC 0038, "Secrets"; docs/library-archive.md, "Backups"). Each is named and sealed by
//! what the backup's own random key makes of its contents' SHA-256: the same file has the same blob, so a later backup
//! writes only what changed, and the drive shows neither names nor hashes. A blob is chunks of 64 KiB, each sealed with
//! XChaCha20-Poly1305 under its number and whether it is the last, so none can be moved, dropped or cut off unseen.
use super::secrets::wipe;
use super::Error;
use crate::{refused, Error as Refused};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{Key as CipherKey, XChaCha20Poly1305, XNonce};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;

const CHUNK: usize = 1 << 16;
const TAG: usize = 16;

/// A backup's own key, kept in it sealed with the passphrase.
pub struct Key([u8; 32]);

impl Drop for Key {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl Key {
    pub fn random() -> Result<Key, Error> {
        let mut key = Key([0; 32]);
        crate::signing::random(&mut key.0).map_err(|e| Error::Failed(format!("no source of randomness: {e}")))?;
        Ok(key)
    }

    pub fn from_hex(text: &str) -> Option<Key> {
        crate::signing::unhex::<32>(text).map(Key)
    }

    pub fn hex(&self) -> String {
        crate::hex(&self.0)
    }

    /// 32 bytes for one use (`label`, of 4 bytes) of one file: all it hashes has a fixed length, which makes SHA-256 a MAC.
    fn derived(&self, label: &[u8; 4], sha256: &str) -> [u8; 32] {
        Sha256::new().chain_update(self.0).chain_update(label).chain_update(sha256).finalize().into()
    }

    /// The name of the blob that holds the contents with this SHA-256.
    pub fn name(&self, sha256: &str) -> String {
        crate::hex(&self.derived(b"name", sha256))
    }

    /// Its own key for each contents, so a chunk's number is nonce enough.
    fn cipher(&self, sha256: &str) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(CipherKey::from_slice(&self.derived(b"blob", sha256)))
    }

    pub fn sealer(&self, sha256: &str) -> Sealer {
        Sealer { cipher: self.cipher(sha256), held: Vec::new(), number: 0 }
    }

    /// Streams the contents of the blob at `path` to `sink`, as `Container::blob` does a plain one's: a caller keeps nothing
    /// of a blob this refuses.
    pub fn open(&self, path: &Path, sha256: &str, size: u64, mut sink: impl FnMut(&[u8]) -> crate::Result<()>) -> crate::Result<()> {
        let damaged = || refused("a blob that is missing or not what its listing says");
        let meta = std::fs::symlink_metadata(path).map_err(|_| damaged())?;
        if !meta.is_file() || meta.len() != sealed_size(size) {
            return Err(damaged());
        }
        let mut file = std::fs::File::open(path).map_err(|e| Refused::io(e, path))?;
        let (cipher, mut hash) = (self.cipher(sha256), Sha256::new());
        let mut left = size;
        for number in 0.. {
            let now = left.min(CHUNK as u64);
            left -= now;
            let mut sealed = Vec::new();
            (&mut file).take(now + TAG as u64).read_to_end(&mut sealed).map_err(|e| Refused::io(e, path))?;
            let bytes = cipher.decrypt(&nonce(number, left == 0), sealed.as_slice()).map_err(|_| damaged())?;
            hash.update(&bytes);
            sink(&bytes)?;
            if left == 0 {
                break;
            }
        }
        if crate::hex(&hash.finalize()) != sha256 {
            return Err(damaged());
        }
        Ok(())
    }
}

fn nonce(number: u64, last: bool) -> XNonce {
    let mut n = XNonce::default();
    for (to, from) in n.iter_mut().zip(number.to_le_bytes().into_iter().chain([u8::from(last)])) {
        *to = from;
    }
    n
}

/// The size of the blob that holds `size` bytes.
pub fn sealed_size(size: u64) -> u64 {
    size.saturating_add(size.div_ceil(CHUNK as u64).max(1).saturating_mul(TAG as u64))
}

/// Seals contents as they are read.
pub struct Sealer {
    cipher: XChaCha20Poly1305,
    /// Not written yet: the last chunk is sealed as the last, so a whole one waits until more comes.
    held: Vec<u8>,
    number: u64,
}

impl Sealer {
    pub fn write(&mut self, bytes: &[u8], out: &mut impl Write) -> std::io::Result<()> {
        self.held.extend_from_slice(bytes);
        while self.held.len() > CHUNK {
            let rest = self.held.split_off(CHUNK);
            self.chunk(false, out)?;
            self.held = rest;
        }
        Ok(())
    }

    pub fn finish(mut self, out: &mut impl Write) -> std::io::Result<()> {
        self.chunk(true, out)
    }

    fn chunk(&mut self, last: bool, out: &mut impl Write) -> std::io::Result<()> {
        let sealed = self.cipher.encrypt(&nonce(self.number, last), self.held.as_slice()).map_err(|_| std::io::Error::other("it could not be sealed"))?;
        self.number += 1;
        out.write_all(&sealed)
    }
}
