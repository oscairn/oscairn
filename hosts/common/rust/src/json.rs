// SPDX-License-Identifier: AGPL-3.0-or-later
//! The read-only JSON value and writer in hosts/common/Json.h.
//! Strings and member names are bytes: sheredom copies non-UTF-8 input bytes too.

mod parser;

pub use parser::parse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Void,
    Bool,
    Int,
    Double,
    String,
    Array,
    Object,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub name: Vec<u8>,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    kind: Kind,
    flag: bool,
    number: f64,
    text: Vec<u8>,
    items: Vec<Value>,
    members: Vec<Member>,
}

static VOID: Value = Value { kind: Kind::Void, flag: false, number: 0.0, text: Vec::new(), items: Vec::new(), members: Vec::new() };

impl Value {
    pub(crate) fn void() -> Self {
        VOID.clone()
    }

    fn empty(kind: Kind) -> Self {
        Self { kind, flag: false, number: 0.0, text: Vec::new(), items: Vec::new(), members: Vec::new() }
    }

    pub(crate) fn boolean(flag: bool) -> Self {
        let mut out = Self::empty(Kind::Bool);
        out.flag = flag;
        out
    }

    pub(crate) fn string(text: Vec<u8>) -> Self {
        let mut out = Self::empty(Kind::String);
        out.text = text;
        out
    }

    pub(crate) fn array(items: Vec<Value>) -> Self {
        let mut out = Self::empty(Kind::Array);
        out.items = items;
        out
    }

    pub(crate) fn object(members: Vec<Member>) -> Self {
        let mut out = Self::empty(Kind::Object);
        out.members = members;
        out
    }

    pub(crate) fn number(token: &[u8]) -> Self {
        // The token is ASCII JSON number syntax, so this conversion cannot fail after validation.
        let text = std::str::from_utf8(token).unwrap_or("0");
        let number = text.parse::<f64>().unwrap_or(0.0);
        let whole = !token.iter().any(|c| matches!(c, b'.' | b'e' | b'E'));
        let kind = if whole && (-2_147_483_648.0..=2_147_483_647.0).contains(&number) { Kind::Int } else { Kind::Double };
        let mut out = Self::empty(kind);
        out.number = number;
        out
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn is_int(&self) -> bool {
        self.kind == Kind::Int
    }
    pub fn is_string(&self) -> bool {
        self.kind == Kind::String
    }
    pub fn is_array(&self) -> bool {
        self.kind == Kind::Array
    }
    pub fn is_object(&self) -> bool {
        self.kind == Kind::Object
    }
    pub fn as_int(&self) -> i32 {
        // Json.h:34's C++ cast is out-of-range UB. On x86 the oracle truncates first,
        // then returns INT_MIN only when the truncated value is outside the int range.
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            let truncated = self.number.trunc();
            if (-2_147_483_648.0..=2_147_483_647.0).contains(&truncated) {
                truncated as i32
            } else {
                i32::MIN
            }
        }
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        {
            self.number as i32
        }
    }
    pub fn as_double(&self) -> f64 {
        self.number
    }
    pub fn as_bool(&self) -> bool {
        self.flag
    }
    pub fn items(&self) -> &[Value] {
        &self.items
    }
    pub fn size(&self) -> usize {
        self.items.len()
    }
    pub fn members(&self) -> &[Member] {
        &self.members
    }
    pub fn has(&self, key: &str) -> bool {
        self.has_bytes(key.as_bytes())
    }
    pub fn has_bytes(&self, key: &[u8]) -> bool {
        self.members.iter().any(|m| m.name == key)
    }
    pub fn get(&self, key: &str) -> &Value {
        self.get_bytes(key.as_bytes())
    }
    pub fn get_bytes(&self, key: &[u8]) -> &Value {
        self.members.iter().find(|m| m.name == key).map_or(&VOID, |m| &m.value)
    }
    pub fn at(&self, i: usize) -> &Value {
        self.items.get(i).unwrap_or(&VOID)
    }
    /// The C++ `toString` result as bytes, including non-UTF-8 string data.
    pub fn to_bytes(&self) -> Vec<u8> {
        match self.kind {
            Kind::String => self.text.clone(),
            Kind::Bool => {
                if self.flag {
                    b"1".to_vec()
                } else {
                    b"0".to_vec()
                }
            }
            Kind::Int => (self.number as i32).to_string().into_bytes(),
            Kind::Double => format_double(self.number).into_bytes(),
            _ => Vec::new(),
        }
    }
    /// A convenience for ordinary UTF-8 text; use `to_bytes` when bytes matter.
    pub fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(&self.to_bytes()).into_owned()
    }
}

impl Drop for Value {
    fn drop(&mut self) {
        // A hostile document can nest deeply. Drain children into a heap work list so dropping a
        // Value does not recursively drop its descendants.
        let mut pending = Vec::new();
        pending.append(&mut self.items);
        for member in self.members.drain(..) {
            pending.push(member.value);
        }
        while let Some(mut value) = pending.pop() {
            pending.append(&mut value.items);
            for member in value.members.drain(..) {
                pending.push(member.value);
            }
        }
    }
}

fn format_double(number: f64) -> String {
    // Json.h uses std::to_chars' shortest general representation. Rust supplies the same shortest
    // digits in fixed notation; make the scientific alternative and keep the shorter encoding.
    let fixed = number.to_string();
    let Some(scientific) = scientific(&fixed) else {
        return fixed;
    };
    if scientific.len() < fixed.len() {
        scientific
    } else {
        fixed
    }
}

fn scientific(fixed: &str) -> Option<String> {
    let (sign, unsigned) = fixed.strip_prefix('-').map_or(("", fixed), |rest| ("-", rest));
    if unsigned == "inf" || unsigned == "NaN" || unsigned.contains(['e', 'E']) {
        return None;
    }
    let decimal = unsigned.find('.').unwrap_or(unsigned.len());
    let digits: String = unsigned.chars().filter(|c| *c != '.').collect();
    let first = digits.find(|c| c != '0')?;
    let exponent = decimal as isize - first as isize - 1;
    let significant = digits[first..].trim_end_matches('0');
    if significant.is_empty() {
        return None;
    }
    let mut mantissa = significant[..1].to_string();
    if significant.len() > 1 {
        mantissa.push('.');
        mantissa.push_str(&significant[1..]);
    }
    let exponent_sign = if exponent < 0 { '-' } else { '+' };
    Some(format!("{sign}{mantissa}e{exponent_sign}{:02}", exponent.unsigned_abs()))
}

pub fn quote(text: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for &c in text {
        if c == b'"' || c == b'\\' {
            out.push(b'\\');
            out.push(c);
        } else if c < 0x20 {
            out.extend_from_slice(format!("\\u{c:04x}").as_bytes());
        } else {
            out.push(c);
        }
    }
    out.push(b'"');
}

/// Append the value as one line of JSON, in the C++ writer's member order.
pub fn write(value: &Value, out: &mut Vec<u8>) {
    enum Item<'a> {
        Value(&'a Value),
        Quote(&'a [u8]),
        Byte(u8),
    }

    let mut pending = vec![Item::Value(value)];
    while let Some(item) = pending.pop() {
        match item {
            Item::Byte(byte) => out.push(byte),
            Item::Quote(text) => quote(text, out),
            Item::Value(value) => match value.kind {
                Kind::Void => out.extend_from_slice(b"null"),
                Kind::Bool => out.extend_from_slice(if value.flag { b"true" } else { b"false" }),
                Kind::Int | Kind::Double => out.extend_from_slice(&value.to_bytes()),
                Kind::String => quote(&value.text, out),
                Kind::Array => {
                    out.push(b'[');
                    pending.push(Item::Byte(b']'));
                    for (i, item) in value.items.iter().enumerate().rev() {
                        pending.push(Item::Value(item));
                        if i != 0 {
                            pending.push(Item::Byte(b','));
                        }
                    }
                }
                Kind::Object => {
                    out.push(b'{');
                    pending.push(Item::Byte(b'}'));
                    for (i, member) in value.members.iter().enumerate().rev() {
                        pending.push(Item::Value(&member.value));
                        pending.push(Item::Byte(b':'));
                        pending.push(Item::Quote(&member.name));
                        if i != 0 {
                            pending.push(Item::Byte(b','));
                        }
                    }
                }
            },
        }
    }
}
