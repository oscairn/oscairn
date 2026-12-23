// SPDX-License-Identifier: AGPL-3.0-or-later
//! Package signatures on this device (RFC 0006): the trust store (`trust.json`) and signing keys
//! (`Keys/<name>.key`) in the data folder. Ported from `core/control/src/trust.cpp` and
//! `core/control/src/packages.cpp`'s `shipped()`.

use super::Session;
use crate::files::{data_home, signing, write_atomically};
use crate::json::{self, Value};
use std::path::PathBuf;

const MAX_TRUST_FILE: u64 = 4 * 1024 * 1024;
const SCOPES: [&str; 4] = ["plugins", "apps", "content", "repositories"];

// The official publisher, org.oscairn, trusted out of the box for plugins, apps and content
// (decided 2026-11-11), as the official repository's root key is for repositories.
const OFFICIAL_PUBLISHER_KEY: &str = "db87e97dba5b24564c782f473c543681bd87c0818bc2e41f37d1f100f3360d69";

/// A key whose signatures this device trusts or revokes (`Control::TrustedKey`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustedKey {
    pub id: String,
    pub key: String,
    pub name: String,
    pub scope: Vec<String>,
    pub revoked: bool,
}

/// A signing key held in `Keys/<name>.key`, without its secret (`Control::SigningKey`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SigningKey {
    pub name: String,
    pub id: String,
    pub key: String,
}

/// Invalid caller input (`-32602`, C++ `std::invalid_argument`) vs runtime/store failure (`-32005`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustError {
    Invalid(String),
    Failed(String),
}

/// Trust-store state held by `Session`.
#[derive(Default)]
pub(super) struct State {
    pub(in crate::session) built_in_keys: Option<Vec<TrustedKey>>,
}

fn bad(why: &str) -> TrustError {
    TrustError::Failed(format!("Trust: {why}"))
}

fn trust_file() -> Result<PathBuf, TrustError> {
    Ok(data_home().map_err(TrustError::Failed)?.join("trust.json"))
}

fn str_field(v: Option<&Value>) -> Result<String, TrustError> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(bad("trust.json is damaged")),
    }
}

fn read_trust() -> Result<Vec<TrustedKey>, TrustError> {
    let file = trust_file()?;
    let Ok(meta) = std::fs::metadata(&file) else { return Ok(Vec::new()) };
    if meta.len() > MAX_TRUST_FILE {
        return Err(bad("trust.json is too large"));
    }
    let bytes = std::fs::read(&file).unwrap_or_default();
    if json::preflight(&bytes, 8).is_some() {
        return Err(bad("trust.json is damaged"));
    }
    let Some(doc) = json::parse(&bytes) else { return Err(bad("trust.json is damaged")) };
    if str_field(doc.member("format"))? != "oscairn.trust" {
        return Err(bad("trust.json is damaged"));
    }
    let Some(Value::Array(keys)) = doc.member("keys") else { return Err(bad("trust.json is damaged")) };
    let mut out = Vec::with_capacity(keys.len());
    for k in keys {
        let key = str_field(k.member("key"))?;
        let name = str_field(k.member("name"))?;
        let id = signing::key_id(&key);
        if id.is_empty() {
            return Err(bad("trust.json is damaged"));
        }
        let mut scope = Vec::new();
        if let Some(Value::Array(items)) = k.member("scope") {
            for x in items {
                scope.push(str_field(Some(x))?);
            }
        }
        let revoked = matches!(k.member("revoked"), Some(Value::Bool(true)));
        out.push(TrustedKey { id, key, name, scope, revoked });
    }
    Ok(out)
}

fn write_trust(keys: &[TrustedKey]) -> Result<(), TrustError> {
    let mut out = String::from(r#"{"format":"oscairn.trust","version":1,"keys":["#);
    for (i, k) in keys.iter().enumerate() {
        let scope: Vec<String> = k.scope.iter().map(|s| json::quote(s)).collect();
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "\n  {{\"key\":{},\"name\":{},\"scope\":[{}],\"revoked\":{}}}",
            json::quote(&k.key),
            json::quote(&k.name),
            scope.join(","),
            if k.revoked { "true" } else { "false" }
        ));
    }
    out.push_str("\n]}\n");
    write_atomically(&trust_file()?, &out).map_err(TrustError::Failed)
}

fn official_publisher() -> TrustedKey {
    TrustedKey {
        id: String::new(),
        key: OFFICIAL_PUBLISHER_KEY.to_owned(),
        name: "Oscairn".to_owned(),
        scope: vec!["apps".to_owned(), "content".to_owned(), "plugins".to_owned()],
        revoked: false,
    }
}

fn key_file(name: &str) -> Result<PathBuf, TrustError> {
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('.')
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    {
        return Err(TrustError::Invalid("a key's name is letters, digits, '.', '-' and '_', at most 64, not starting with '.'".to_owned()));
    }
    Ok(data_home().map_err(TrustError::Failed)?.join("Keys").join(format!("{name}.key")))
}

impl Session {
    /// Stands other keys in for the built-in ones (C++ `setBuiltInKeys`), as a test of the built-in rules needs.
    pub fn set_built_in_keys(&mut self, keys: Vec<TrustedKey>) {
        self.trust.built_in_keys = Some(keys);
    }

    fn built_in_keys(&self) -> Vec<TrustedKey> {
        if self.repositories.hide_official {
            return Vec::new();
        }
        let mut keys = self.trust.built_in_keys.clone().unwrap_or_else(|| vec![official_publisher()]);
        for k in &mut keys {
            k.id = signing::key_id(&k.key);
        }
        keys
    }

    /// `trust.json`'s entry for a built-in key wins: one revoking it, or one left by removing it.
    fn with_built_in(&self, mut keys: Vec<TrustedKey>) -> Vec<TrustedKey> {
        for k in self.built_in_keys() {
            if !keys.iter().any(|t| t.key == k.key) {
                keys.push(k);
            }
        }
        keys
    }

    pub(super) fn trust_keys_with_built_in(&self) -> Result<Vec<TrustedKey>, String> {
        let keys = read_trust().map_err(|e| match e {
            TrustError::Invalid(s) | TrustError::Failed(s) => s,
        })?;
        Ok(self.with_built_in(keys))
    }

    /// `Session::trustedKeys`: `trust.json`'s, then the built-in publisher keys, then the shipped
    /// repositories' root keys (trusted for `repositories` only), each unless `trust.json` overrides it.
    pub fn trusted_keys(&self) -> Result<Vec<TrustedKey>, TrustError> {
        let mut keys = self.with_built_in(read_trust()?);
        for r in self.shipped_repositories() {
            if !keys.iter().any(|k| k.key == r.key) {
                keys.push(TrustedKey {
                    id: signing::key_id(&r.key),
                    key: r.key,
                    name: r.name,
                    scope: vec!["repositories".to_owned()],
                    revoked: false,
                });
            }
        }
        Ok(keys)
    }

    /// `Session::setTrustedKey`: validate, deduplicate and sort scope, upsert in `trust.json`.
    pub fn set_trusted_key(&mut self, mut t: TrustedKey) -> Result<(), TrustError> {
        t.id = signing::key_id(&t.key);
        if t.id.is_empty() {
            return Err(TrustError::Invalid("not a public key: 64 lowercase hex digits".to_owned()));
        }
        if t.name.is_empty() || t.name.len() > 256 {
            return Err(TrustError::Invalid("a trusted key needs a name of at most 256 bytes".to_owned()));
        }
        for s in &t.scope {
            if !SCOPES.contains(&s.as_str()) {
                return Err(TrustError::Invalid(format!("unknown trust scope {s}; plugins, apps, content or repositories")));
            }
        }
        t.scope.sort();
        t.scope.dedup();
        let mut keys = read_trust()?;
        if let Some(at) = keys.iter_mut().find(|k| k.key == t.key) {
            *at = t;
        } else {
            keys.push(t);
        }
        write_trust(&keys)
    }

    /// `Session::removeTrustedKey`: a built-in key stays in `trust.json` trusted for nothing;
    /// any other is dropped (or fails if absent).
    pub fn remove_trusted_key(&mut self, id: &str) -> Result<(), TrustError> {
        let mut keys = read_trust()?;
        for b in self.built_in_keys() {
            if b.id == id {
                let mut gone = b.clone();
                gone.scope.clear();
                for k in &keys {
                    if k.key == b.key {
                        gone.name.clone_from(&k.name);
                    }
                }
                keys.retain(|k| k.key != b.key);
                keys.push(gone);
                return write_trust(&keys);
            }
        }
        let before = keys.len();
        keys.retain(|k| k.id != id);
        if keys.len() == before {
            return Err(bad(&format!("no trusted key {id}")));
        }
        write_trust(&keys)
    }

    /// `Session::signingKeys`: every readable, user-private `Keys/<name>.key`, sorted by name.
    pub fn signing_keys(&self) -> Result<Vec<SigningKey>, TrustError> {
        let mut out = Vec::new();
        let dir = data_home().map_err(TrustError::Failed)?.join("Keys");
        if dir.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("key") {
                        continue;
                    }
                    if path.file_name().and_then(|n| n.to_str()).is_none_or(|n| n.starts_with('.')) {
                        continue;
                    }
                    // Not a key, or others can read it: not offered.
                    if let Ok(k) = signing::load_key(&path) {
                        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
                        let key = k.public_key().to_owned();
                        let id = signing::key_id(&key);
                        out.push(SigningKey { name, id, key });
                    }
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// `Session::makeSigningKey`: create a new user-private Ed25519 key in `Keys/<name>.key`.
    pub fn make_signing_key(&mut self, name: &str) -> Result<SigningKey, TrustError> {
        let file = key_file(name)?;
        if std::fs::metadata(&file).is_ok() {
            return Err(TrustError::Invalid(format!("there is a key named {name} already")));
        }
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| TrustError::Failed(e.to_string()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let k = signing::make_key(&file).map_err(TrustError::Failed)?;
        let key = k.public_key().to_owned();
        let id = signing::key_id(&key);
        Ok(SigningKey { name: name.to_owned(), id, key })
    }
}
