// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a passphrase seals in a backup (RFC 0038, "Secrets"), its signing keys or an encrypted one's key and manifest: one
//! blob, a header with the Argon2id parameters, the salt and the nonce, then the contents sealed with XChaCha20-Poly1305
//! (Monocypher's `crypto_aead_lock`). The header is authenticated with them, so neither the contents nor the parameters can
//! be changed without the passphrase.
use super::Error;
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};

const MAGIC: &[u8; 18] = b"oscairn-secrets-1\0";
const HEADER: usize = MAGIC.len() + 12 + 16 + 24;
/// RFC 9106's choice for a device short of memory: 64 MiB, 3 passes, 4 lanes.
const COST: [u32; 3] = [64 << 10, 3, 4];
/// The most a backup may ask for: its header is read before the passphrase proves anything.
const MOST: [u32; 3] = [256 << 10, 10, 16];
/// The most bytes sealed: signing keys, of about 80 bytes each, or a manifest.
pub const MAX: u64 = 4 << 20;
pub const SHORTEST: usize = 8;

pub fn wipe(bytes: &mut [u8]) {
    bytes.fill(0);
    std::hint::black_box(bytes);
}

fn cipher(passphrase: &str, [memory, passes, lanes]: [u32; 3], salt: &[u8]) -> Result<XChaCha20Poly1305, Error> {
    let failed = |e: argon2::Error| Error::Failed(format!("the passphrase could not be used: {e}"));
    let params = Params::new(memory, passes, lanes, Some(32)).map_err(failed)?;
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(passphrase.as_bytes(), salt, &mut key).map_err(failed)?;
    let cipher = XChaCha20Poly1305::new(Key::from_slice(&key));
    wipe(&mut key);
    Ok(cipher)
}

pub fn seal(passphrase: &str, mut contents: Vec<u8>) -> Result<Vec<u8>, Error> {
    if passphrase.chars().count() < SHORTEST {
        return Err(Error::Failed(format!("a passphrase has at least {SHORTEST} characters")));
    }
    let mut random = [0u8; 40]; // the salt, then the nonce
    crate::signing::random(&mut random).map_err(|e| Error::Failed(format!("no source of randomness: {e}")))?;
    let (salt, nonce) = random.split_at(16);
    let mut out = MAGIC.to_vec();
    COST.iter().for_each(|n| out.extend_from_slice(&n.to_le_bytes()));
    out.extend_from_slice(&random);
    let sealed = cipher(passphrase, COST, salt)?.encrypt(XNonce::from_slice(nonce), Payload { msg: &contents, aad: &out });
    wipe(&mut contents);
    out.extend_from_slice(&sealed.map_err(|_| Error::Failed("the secrets could not be sealed".into()))?);
    Ok(out)
}

/// The contents, or `Error::Passphrase` when the passphrase does not open them (or they were changed: the two look alike).
pub fn open(passphrase: &str, blob: &[u8]) -> Result<Vec<u8>, Error> {
    let damaged = || Error::refused("its secrets are not in a form this Oscairn reads");
    let (header, sealed) = blob.split_at_checked(HEADER).ok_or_else(damaged)?;
    let rest = header.strip_prefix(MAGIC).ok_or_else(damaged)?;
    let (costs, random) = rest.split_at_checked(12).ok_or_else(damaged)?;
    let (salt, nonce) = random.split_at_checked(16).ok_or_else(damaged)?;
    let mut cost = [0u32; 3];
    for ((n, bytes), most) in cost.iter_mut().zip(costs.chunks_exact(4)).zip(MOST) {
        *n = u32::from_le_bytes(bytes.try_into().map_err(|_| damaged())?);
        if *n > most {
            return Err(damaged());
        }
    }
    cipher(passphrase, cost, salt)?.decrypt(XNonce::from_slice(nonce), Payload { msg: sealed, aad: header }).map_err(|_| Error::Passphrase)
}
