// SPDX-License-Identifier: AGPL-3.0-or-later
//! JSON as the C++ control layer reads it: `jsonPreflight` (core/control/src/JsonInput.h) and then
//! sheredom's `json_parse` with its default (strict) flags. Objects keep their members in order,
//! duplicates included, and a lookup takes the first, as `detail::member` does; numbers keep their
//! text, so a request's ID is echoed as written. What either refuses, this refuses, and nothing more.

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// The number as written.
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    /// The first member named `key`, or none when this is not an object or lacks it.
    pub fn member(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(members) => members.iter().find(|(name, _)| name == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Whether an object's members name one key twice: in one pass, as the C++'s `std::set`.
pub fn repeats(members: &[(String, Value)]) -> bool {
    let mut seen = std::collections::HashSet::with_capacity(members.len());
    members.iter().any(|(name, _)| !seen.insert(name.as_str()))
}

/// `jsonPreflight`: invalid UTF-8, a control character inside a string, or nesting deeper than
/// `max_depth`, each by the C++'s message; none when the text may go to the parser.
pub fn preflight(s: &[u8], max_depth: usize) -> Option<&'static str> {
    let mut depth = 0usize;
    let (mut quoted, mut escaped) = (false, false);
    let mut i = 0;
    while i < s.len() {
        let ch = s.get(i).copied().unwrap_or(0);
        if ch >= 128 {
            let (mut n, mut code, minimum) = match ch {
                0xC2..=0xDF => (1, u32::from(ch & 31), 0x80),
                0xE0..=0xEF => (2, u32::from(ch & 15), 0x800),
                0xF0..=0xF4 => (3, u32::from(ch & 7), 0x10000),
                _ => return Some("Invalid UTF-8"),
            };
            while n > 0 {
                n -= 1;
                i += 1;
                match s.get(i) {
                    Some(&b) if b & 0xC0 == 0x80 => code = (code << 6) | u32::from(b & 63),
                    _ => return Some("Invalid UTF-8"),
                }
            }
            if code < minimum || code > 0x10FFFF || (0xD800..=0xDFFF).contains(&code) {
                return Some("Invalid UTF-8");
            }
            escaped = false;
        } else if quoted {
            if ch < 32 {
                return Some("Unescaped control character");
            }
            if escaped {
                escaped = false;
            } else if ch == b'\\' {
                escaped = true;
            } else if ch == b'"' {
                quoted = false;
            }
        } else if ch == b'"' {
            quoted = true;
        } else if ch == b'[' || ch == b'{' {
            depth += 1;
            if depth > max_depth {
                return Some("JSON nesting limit exceeded");
            }
        } else if (ch == b']' || ch == b'}') && depth > 0 {
            depth -= 1;
        }
        i += 1;
    }
    None
}

/// The value of `s`, or none where sheredom's strict `json_parse` gives none. Recursion is bounded
/// by what `preflight` let through; past 4096 levels (never, after it) the text is refused.
pub fn parse(s: &[u8]) -> Option<Value> {
    let mut p = Parser { s, at: 0, depth: 0 };
    let v = p.value()?;
    p.skip();
    (p.at == s.len()).then_some(v)
}

/// A JSON string literal as `detail::quote` writes one: quotes, backslashes and control characters escaped.
pub fn quote(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 32 => {
                let b = c as usize;
                out.push_str("\\u00");
                out.push(char::from(*HEX.get(b >> 4).unwrap_or(&b'0')));
                out.push(char::from(*HEX.get(b & 15).unwrap_or(&b'0')));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.at).copied()
    }
    fn skip(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\r' | b'\t' | b'\n')) {
            self.at += 1;
        }
    }
    fn digit(&self) -> bool {
        self.peek().is_some_and(|c| c.is_ascii_digit())
    }
    fn value(&mut self) -> Option<Value> {
        self.skip();
        // What follows a value is not checked here (sheredom checks it after a number, not after a
        // literal): it must be what its container or the end allows, which comes to the same.
        let rest = self.s.get(self.at..)?;
        match rest.first()? {
            b'"' => self.string().map(Value::String),
            b'{' => self.nested(Self::object),
            b'[' => self.nested(Self::array),
            b'-' | b'0'..=b'9' => self.number(),
            _ if rest.starts_with(b"true") => self.literal(4, Value::Bool(true)),
            _ if rest.starts_with(b"false") => self.literal(5, Value::Bool(false)),
            _ if rest.starts_with(b"null") => self.literal(4, Value::Null),
            _ => None,
        }
    }
    fn literal(&mut self, length: usize, v: Value) -> Option<Value> {
        self.at += length;
        Some(v)
    }
    fn nested(&mut self, f: fn(&mut Self) -> Option<Value>) -> Option<Value> {
        self.depth += 1;
        if self.depth > 4096 {
            return None;
        }
        let v = f(self);
        self.depth -= 1;
        v
    }
    fn object(&mut self) -> Option<Value> {
        self.at += 1; // '{'
        let mut members = Vec::new();
        loop {
            self.skip();
            match self.peek()? {
                b'}' => {
                    self.at += 1;
                    return Some(Value::Object(members));
                }
                b',' if !members.is_empty() => {
                    self.at += 1;
                    self.skip();
                }
                _ if !members.is_empty() => return None,
                _ => {}
            }
            if self.peek()? != b'"' {
                return None;
            }
            let name = self.string()?;
            self.skip();
            if self.peek()? != b':' {
                return None;
            }
            self.at += 1;
            let v = self.value()?;
            members.push((name, v));
        }
    }
    fn array(&mut self) -> Option<Value> {
        self.at += 1; // '['
        let mut items = Vec::new();
        loop {
            self.skip();
            match self.peek()? {
                b']' => {
                    self.at += 1;
                    return Some(Value::Array(items));
                }
                b',' if !items.is_empty() => self.at += 1,
                _ if !items.is_empty() => return None,
                _ => {}
            }
            items.push(self.value()?);
        }
    }
    fn number(&mut self) -> Option<Value> {
        let start = self.at;
        let signed = self.peek() == Some(b'-');
        if signed {
            self.at += 1;
            // sheredom lets a sign at the very end of the text through as a number ("-" alone is one).
            if self.peek().is_some() && !self.digit() {
                return None;
            }
        }
        if self.peek() == Some(b'0') {
            self.at += 1;
            if self.digit() {
                return None;
            }
        }
        while self.digit() {
            self.at += 1;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if !self.digit() {
                return None;
            }
            while self.digit() {
                self.at += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'-' | b'+')) {
                self.at += 1;
            }
            // An exponent without digits fails there, and at the end of the text fails too (sheredom steps past the end).
            if !self.digit() {
                return None;
            }
            while self.digit() {
                self.at += 1;
            }
        }
        let text = std::str::from_utf8(self.s.get(start..self.at)?).ok()?;
        Some(Value::Number(text.to_owned()))
    }
    fn hex4(&self, at: usize) -> Option<u32> {
        let digits = self.s.get(at..at + 4)?;
        digits.iter().try_fold(0u32, |n, &d| Some(n << 4 | char::from(d).to_digit(16)?))
    }
    fn string(&mut self) -> Option<String> {
        self.at += 1; // '"'
        let mut out = Vec::new();
        loop {
            let c = self.peek()?;
            match c {
                b'"' => {
                    self.at += 1;
                    return String::from_utf8(out).ok();
                }
                0 | b'\t' | b'\r' | b'\n' => return None,
                b'\\' => {
                    self.at += 1;
                    let e = self.peek()?;
                    self.at += 1;
                    match e {
                        b'"' | b'\\' | b'/' => out.push(e),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let mut code = self.hex4(self.at)?;
                            self.at += 4;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // The low half must follow at once, as \uDC00 to \uDFFF.
                                if self.s.get(self.at..self.at + 2) != Some(b"\\u".as_slice()) {
                                    return None;
                                }
                                let low = self.hex4(self.at + 2)?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return None;
                                }
                                self.at += 6;
                                code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                            }
                            let ch = char::from_u32(code)?; // a lone low half is no char
                            out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                        }
                        _ => return None,
                    }
                }
                _ => {
                    out.push(c);
                    self.at += 1;
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn ok(s: &str) -> bool {
        preflight(s.as_bytes(), 32).is_none() && parse(s.as_bytes()).is_some()
    }

    #[test]
    fn a_key_twice_is_found_in_linear_time() {
        // 200,000 members: one pass takes milliseconds; comparing each with every earlier one, minutes.
        let mut members: Vec<(String, Value)> = (0..200_000).map(|i| (format!("k{i}"), Value::Null)).collect();
        let started = std::time::Instant::now();
        assert!(!repeats(&members));
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        members.push(("k7".into(), Value::Null));
        assert!(repeats(&members));
    }

    #[test]
    fn strict_json_as_sheredom_reads_it() {
        for good in ["{}", " [1, -0, 0.5, 1e5, 1E+2, 2e-3] ", "\"\\u00e9\\ud83d\\ude00\\/\"", "-", "true", "{\"a\":1,\"a\":2}", "[[],{}]"] {
            assert!(ok(good), "{good}");
        }
        for bad in [
            "",
            " ",
            "{\"a\":1,}",
            "[1,]",
            "01",
            "1.",
            "1e",
            "1e+",
            ".5",
            "+1",
            "[-]",
            "tru",
            "{a:1}",
            "'a'",
            "[1 2]",
            "\"\\x\"",
            "\"\\ud800\"",
            "\"\\udc00\"",
            "\"\\ud800\\u0041\"",
            "\"a\tb\"",
            "{\"a\" 1}",
            "1 1",
            "[1}",
            "NaN",
            "\"\\u12\"",
            "[1true]",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }

    #[test]
    fn members_strings_and_numbers_kept() {
        let v = parse(br#"{"id":1.50,"x":"\u0041\n","id":2}"#).unwrap();
        assert_eq!(v.member("id"), Some(&Value::Number("1.50".into())));
        assert_eq!(v.member("x"), Some(&Value::String("A\n".into())));
        assert_eq!(quote("a\"\\\u{1}é/"), "\"a\\\"\\\\\\u0001é/\"");
    }

    #[test]
    fn preflight_as_the_cpp() {
        assert_eq!(preflight(b"\xff", 32), Some("Invalid UTF-8"));
        assert_eq!(preflight(b"\xed\xa0\x80", 32), Some("Invalid UTF-8"));
        assert_eq!(preflight(b"\"\x01\"", 32), Some("Unescaped control character"));
        assert_eq!(preflight("[".repeat(33).as_bytes(), 32), Some("JSON nesting limit exceeded"));
        assert_eq!(preflight(b"\"[[[\"", 1), None);
    }
}
