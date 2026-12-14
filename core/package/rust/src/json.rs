// SPDX-License-Identifier: AGPL-3.0-or-later
//! JSON values as the package reader needs them: objects keep their order, a key twice is
//! refused (a signed manifest must mean one thing to every reader), and nesting is bounded.
//! From the #24 experiment (experiments/rust-package), with `Obj` for strict field reads.
use serde::de::{DeserializeSeed, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use std::cell::Cell;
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
    parse_within(text, depth, usize::MAX)
}

/// As parse, refused as soon as it has read more than `values` values (an object's members
/// count once each), so a flood of small values stops before it fills memory (#645).
pub fn parse_within(text: &[u8], depth: usize, values: usize) -> Result<Value, String> {
    let left = Cell::new(values);
    let mut de = serde_json::Deserializer::from_slice(text);
    let value = Seed(depth, &left).deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(value)
}

/// The nesting left and the values left.
#[derive(Clone, Copy)]
struct Seed<'a>(usize, &'a Cell<usize>);

impl<'de> DeserializeSeed<'de> for Seed<'_> {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        let left = self.1.get().checked_sub(1).ok_or_else(|| D::Error::custom("JSON value limit exceeded"))?;
        self.1.set(left);
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed<'_> {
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
        while let Some(v) = seq.next_element_seed(Seed(inner, self.1))? {
            out.push(v);
        }
        out.shrink_to_fit(); // a small list keeps no spare room: what a flood of them costs is what it holds
        Ok(Value::Array(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let inner = self.0.checked_sub(1).ok_or_else(|| A::Error::custom("JSON nesting limit exceeded"))?;
        let mut out: Vec<(String, Value)> = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            if out.iter().any(|(k, _)| *k == key) {
                return Err(A::Error::custom(format!("a key twice: {key}")));
            }
            let value = map.next_value_seed(Seed(inner, self.1))?;
            out.push((key, value));
        }
        out.shrink_to_fit();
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

    #[test]
    fn refuses_duplicates_depth_and_trailing() {
        assert!(parse(br#"{"a":1,"a":2}"#, 4).is_err());
        assert!(parse(b"[[[1]]]", 2).is_err());
        assert!(parse(b"[[[1]]]", 3).is_ok());
        assert!(parse(b"{} x", 4).is_err());
        assert_eq!(parse(br#"{"v":3}"#, 2), Ok(Value::Object(vec![("v".into(), Value::U64(3))])));
        assert_eq!(parse(br#"3.0"#, 2), Ok(Value::F64(3.0)));
        assert!(parse_within(br#"{"a":[1,2]}"#, 4, 4).is_ok());
        assert!(parse_within(br#"{"a":[1,2]}"#, 4, 3).is_err());
    }
}
