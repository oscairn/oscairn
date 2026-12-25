// SPDX-License-Identifier: AGPL-3.0-or-later
//! JSON values as the package reader needs them: objects keep their order, a key twice is
//! refused (a signed manifest must mean one thing to every reader), and nesting is bounded.
//! From the #24 experiment (experiments/rust-package), with `Obj` for strict field reads.
use serde::de::{DeserializeSeed, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    U64(u64),
    I64(i64),
    F64(f64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    /// An object's member; None when this is not an object or lacks it.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }
    /// A non-negative integer written as one (not `1.0` or `1e3`).
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Value::U64(n) => Some(n),
            _ => None,
        }
    }
    /// A JSON number as f64, whatever its form.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::U64(n) => Some(n as f64),
            Value::I64(n) => Some(n as f64),
            Value::F64(n) => Some(n),
            _ => None,
        }
    }
}

/// Parses `text` as one JSON value nested at most `depth` arrays and objects deep.
pub fn parse(text: &[u8], depth: usize) -> Result<Value, String> {
    let mut de = serde_json::Deserializer::from_slice(text);
    let value = Seed(depth).deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(value)
}

struct Seed(usize);

impl<'de> DeserializeSeed<'de> for Seed {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::U64(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::I64(v))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Value::F64(v))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let inner = self.0.checked_sub(1).ok_or_else(|| A::Error::custom("JSON nesting limit exceeded"))?;
        let mut out = Vec::new();
        while let Some(v) = seq.next_element_seed(Seed(inner))? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let inner = self.0.checked_sub(1).ok_or_else(|| A::Error::custom("JSON nesting limit exceeded"))?;
        let mut out: Vec<(String, Value)> = Vec::new();
        let mut seen = std::collections::HashSet::new(); // not a search of `out`: a hostile manifest has a million keys
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.clone()) {
                return Err(A::Error::custom(format!("a key twice: {key}")));
            }
            let value = map.next_value_seed(Seed(inner))?;
            out.push((key, value));
        }
        Ok(Value::Object(out))
    }
}

/// An object read field by field: every field it holds must be one the format names, and each
/// read says what it wanted when the field is missing or of another type.
pub struct Obj<'a> {
    members: &'a [(String, Value)],
    what: &'a str,
}

impl<'a> Obj<'a> {
    pub fn new(v: &'a Value, what: &'a str, allowed: &[&str]) -> crate::Result<Obj<'a>> {
        let Value::Object(members) = v else { return Err(crate::refused(format!("{what} is not an object"))) };
        if let Some((k, _)) = members.iter().find(|(k, _)| !allowed.contains(&k.as_str())) {
            return Err(crate::refused(format!("{what} has a field the format does not have: {k}")));
        }
        Ok(Obj { members, what })
    }
    pub fn get(&self, key: &str) -> Option<&'a Value> {
        self.members.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    fn wrong(&self, key: &str, wanted: &str) -> crate::Error {
        crate::refused(format!("{}: `{key}` is missing or not {wanted}", self.what))
    }
    pub fn str(&self, key: &str) -> crate::Result<&'a str> {
        self.get(key).and_then(Value::as_str).ok_or_else(|| self.wrong(key, "text"))
    }
    /// Text, or None when the field is absent.
    pub fn opt_str(&self, key: &str) -> crate::Result<Option<&'a str>> {
        self.get(key).map(|v| v.as_str().ok_or_else(|| self.wrong(key, "text"))).transpose()
    }
    pub fn u64(&self, key: &str) -> crate::Result<u64> {
        self.get(key).and_then(Value::as_u64).ok_or_else(|| self.wrong(key, "a whole number"))
    }
    pub fn array(&self, key: &str) -> crate::Result<&'a [Value]> {
        match self.get(key) {
            Some(Value::Array(items)) => Ok(items),
            _ => Err(self.wrong(key, "a list")),
        }
    }
    /// A list, or empty when the field is absent.
    pub fn opt_array(&self, key: &str) -> crate::Result<&'a [Value]> {
        if self.get(key).is_none() {
            return Ok(&[]);
        }
        self.array(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A manifest is read before its signature is checked: 200,000 keys took half a minute.
    #[test]
    fn an_object_of_many_keys_is_read_quickly() {
        let keys: Vec<String> = (0..200_000).map(|i| format!("\"{i}\":0")).collect();
        let started = std::time::Instant::now();
        assert!(parse(format!("{{{}}}", keys.join(",")).as_bytes(), 2).is_ok());
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    #[test]
    fn refuses_duplicates_depth_and_trailing() {
        assert!(parse(br#"{"a":1,"a":2}"#, 4).is_err());
        assert!(parse(b"[[[1]]]", 2).is_err());
        assert!(parse(b"[[[1]]]", 3).is_ok());
        assert!(parse(b"{} x", 4).is_err());
        assert_eq!(parse(br#"{"v":3}"#, 2), Ok(Value::Object(vec![("v".into(), Value::U64(3))])));
        assert_eq!(parse(br#"3.0"#, 2), Ok(Value::F64(3.0)));
    }
}
