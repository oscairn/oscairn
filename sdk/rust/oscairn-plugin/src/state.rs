// SPDX-License-Identifier: MIT
//! The saved state's format: what `clap.state` writes for a plugin on this crate. Little-endian, so the same on every
//! CPU architecture:
//!
//! ```text
//! "OSCS"  magic
//! u8      1, this format
//! u32     the plugin's STATE_VERSION
//! u32     n, then n times: u32 parameter id, f64 value
//! u32     m, then m bytes: the plugin's own body (Plugin::save)
//! ```
//!
//! Parameters are kept by id, so a state stays readable when parameters are added (they load at their defaults) or
//! reordered. A state not starting with the magic goes to `Plugin::load_foreign`.

const MAGIC: &[u8; 4] = b"OSCS";
const FORMAT: u8 = 1;

/// A state as [`read`] takes it apart.
#[derive(Debug, PartialEq)]
pub struct SavedState<'a> {
    pub version: u32,
    pub values: Vec<(u32, f64)>,
    pub body: &'a [u8],
}

/// The state's bytes: the parameter values by id and the plugin's body.
pub fn write(version: u32, values: impl IntoIterator<Item = (u32, f64)>, body: &[u8]) -> Vec<u8> {
    let values: Vec<_> = values.into_iter().collect();
    let mut out = Vec::with_capacity(17 + values.len() * 12 + body.len());
    out.extend_from_slice(MAGIC);
    out.push(FORMAT);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&(values.len() as u32).to_le_bytes());
    for (id, value) in values {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// Ok(None): not this format (no magic). Err: this format, but cut short or of a newer format.
pub fn read(bytes: &[u8]) -> Result<Option<SavedState<'_>>, String> {
    let Some(rest) = bytes.strip_prefix(MAGIC) else { return Ok(None) };
    let mut r = Reader(rest);
    let format = r.take(1)?[0];
    if format != FORMAT {
        return Err(format!("state format {format} is newer than this build reads ({FORMAT})"));
    }
    let version = r.u32()?;
    let n = r.u32()? as usize;
    if n > r.0.len() / 12 {
        return Err("state cut short".into());
    }
    let mut values = Vec::with_capacity(n);
    for _ in 0..n {
        let id = r.u32()?;
        let value = f64::from_le_bytes(r.take(8)?.try_into().unwrap_or_default());
        values.push((id, value));
    }
    let m = r.u32()? as usize;
    let body = r.take(m)?;
    if !r.0.is_empty() {
        return Err("state has bytes past its end".into());
    }
    Ok(Some(SavedState { version, values, body }))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.0.len() < n {
            return Err("state cut short".into());
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let bytes = write(3, [(7, 0.5), (1, -2.0)], b"body");
        let s = read(&bytes).unwrap().unwrap();
        assert_eq!(s, SavedState { version: 3, values: vec![(7, 0.5), (1, -2.0)], body: b"body" });
    }

    #[test]
    fn foreign_and_damaged_states() {
        assert_eq!(read(b"<xml/>"), Ok(None));
        assert_eq!(read(b""), Ok(None));
        let bytes = write(1, [(1, 1.0)], b"abc");
        for cut in 4..bytes.len() {
            assert!(read(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(read(&longer).is_err());
        let mut newer = bytes;
        newer[4] = 2;
        assert!(read(&newer).unwrap_err().contains("newer"));
        // A count larger than the bytes could hold is refused before anything is reserved for it.
        assert!(read(b"OSCS\x01\x01\x00\x00\x00\xff\xff\xff\xff").is_err());
    }
}
