// SPDX-License-Identifier: AGPL-3.0-or-later
//! The patch as the C++ plugin kept it: a JUCE ValueTree, saved as JUCE writes XML. Values, numbers and XML are read
//! and written as JUCE 9 does (`var`, `String::getDoubleValue`, `serialiseDouble`, `XmlDocument`, `XmlElement`), so a
//! state the C++ plugin saved opens unchanged and this plugin saves the same bytes for the same patch.

/// A property's value (a JUCE `var` of the kinds a patch holds).
#[derive(Clone, Debug, PartialEq)]
pub enum Var {
    Int(i32),
    Double(f64),
    Str(String),
}

impl Var {
    /// `(int) var`.
    pub fn to_int(&self) -> i32 {
        match self {
            Var::Int(i) => *i,
            Var::Double(d) => *d as i32,
            Var::Str(s) => int_value(s),
        }
    }
    /// `(float) var`.
    pub fn to_float(&self) -> f32 {
        match self {
            Var::Int(i) => *i as f32,
            Var::Double(d) => *d as f32,
            Var::Str(s) => double_value(s) as f32,
        }
    }
    /// `var::toString()`.
    pub fn text(&self) -> String {
        match self {
            Var::Int(i) => i.to_string(),
            Var::Double(d) => serialise_double(*d),
            Var::Str(s) => s.clone(),
        }
    }
}

/// A ValueTree: a type, its properties in order and its children.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
    pub kind: String,
    pub props: Vec<(String, Var)>,
    pub children: Vec<Tree>,
}

impl Tree {
    pub fn new(kind: &str) -> Tree {
        Tree { kind: kind.to_owned(), props: Vec::new(), children: Vec::new() }
    }
    /// The first property of this name.
    pub fn get(&self, name: &str) -> Option<&Var> {
        self.props.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }
    /// `setProperty`: replaces the value of a property it has, else adds it at the end.
    pub fn set(&mut self, name: &str, value: Var) -> &mut Tree {
        match self.props.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => *v = value,
            None => self.props.push((name.to_owned(), value)),
        }
        self
    }
    pub fn int(&self, name: &str, default: i32) -> i32 {
        self.get(name).map_or(default, Var::to_int)
    }
    pub fn float(&self, name: &str, default: f32) -> f32 {
        self.get(name).map_or(default, Var::to_float)
    }
    pub fn text(&self, name: &str) -> String {
        self.get(name).map(Var::text).unwrap_or_default()
    }

    /// `toXmlString()` with JUCE's default format: the UTF-8 header, CR LF lines, two-space indents and attributes
    /// wrapped once a line passes 60 bytes.
    pub fn to_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n\r\n");
        self.write_element(&mut out, 0);
        out.push_str("\r\n");
        out
    }

    fn write_element(&self, out: &mut String, indent: usize) {
        out.push('<');
        out.push_str(&self.kind);
        // As `copyToXmlAttributes`: `setAttribute` per property, so a repeated name keeps its first place.
        let mut attributes: Vec<(&str, String)> = Vec::with_capacity(self.props.len());
        for (name, value) in &self.props {
            match attributes.iter_mut().find(|(n, _)| n == name) {
                Some((_, v)) => *v = value.text(),
                None => attributes.push((name, value.text())),
            }
        }
        let mut line = 0usize;
        for (name, value) in attributes {
            if line > 60 {
                out.push_str("\r\n");
                out.extend(std::iter::repeat_n(' ', indent + self.kind.chars().count() + 1));
                line = 0;
            }
            let start = out.len();
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            escape(out, &value);
            out.push('"');
            line += out.len() - start;
        }
        if self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for child in &self.children {
            out.push_str("\r\n");
            out.extend(std::iter::repeat_n(' ', indent + 2));
            child.write_element(out, indent + 2);
        }
        out.push_str("\r\n");
        out.extend(std::iter::repeat_n(' ', indent));
        out.push_str("</");
        out.push_str(&self.kind);
        out.push('>');
    }
}

/// `XmlOutputFunctions::escapeIllegalXmlChars` for an attribute (new lines escaped).
fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        let legal = c.is_ascii_alphanumeric() || " .,;:-()_+=?!$#@[]/|*%~{}'\\".contains(c);
        match c {
            _ if legal => out.push(c),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '>' => out.push_str("&gt;"),
            '<' => out.push_str("&lt;"),
            _ => {
                out.push_str("&#");
                out.push_str(&u32::from(c).to_string());
                out.push(';');
            }
        }
    }
}

/// Whitespace as `iswspace` in the C locale.
fn is_space(c: char) -> bool {
    c == ' ' || ('\t'..='\r').contains(&c)
}

/// `String::getIntValue`: optional spaces, an optional minus, then digits, wrapping as the C++ unsigned sum does.
pub fn int_value(s: &str) -> i32 {
    let s = s.trim_start_matches(is_space);
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let mut v = 0u32;
    for c in digits.chars() {
        let Some(d) = c.to_digit(10) else { break };
        v = v.wrapping_mul(10).wrapping_add(d);
    }
    if negative {
        (v as i32).wrapping_neg()
    } else {
        v as i32
    }
}

/// `String::getDoubleValue` (`CharacterFunctions::readDoubleValue`): at most 18 significant digits are kept, the rest
/// only move the exponent, then the C library reads the result.
pub fn double_value(text: &str) -> f64 {
    const MAX_DIGITS: i32 = 18;
    let t: Vec<char> = text.trim_start_matches(is_space).chars().collect();
    let at = |i: usize| t.get(i).copied().unwrap_or('\0');
    let mut i = 0;
    let mut buffer = String::new();
    let mut negative = false;
    match at(0) {
        '-' => {
            negative = true;
            buffer.push('-');
            i = 1;
        }
        '+' => i = 1,
        _ => {}
    }
    match at(i) {
        'n' | 'N' => {
            return if matches!(at(i + 1), 'a' | 'A') && matches!(at(i + 2), 'n' | 'N') { f64::NAN } else { 0.0 };
        }
        'i' | 'I' => {
            return if matches!(at(i + 1), 'n' | 'N') && matches!(at(i + 2), 'f' | 'F') {
                if negative {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                }
            } else {
                0.0
            };
        }
        _ => {}
    }
    let (mut digits, mut extra) = (0, 0i32);
    let (mut point, mut leading_zeros) = (false, false);
    loop {
        let c = at(i);
        if c.is_ascii_digit() {
            i += 1;
            if point {
                if digits >= MAX_DIGITS {
                    continue;
                }
            } else {
                if digits >= MAX_DIGITS {
                    extra += 1;
                    continue;
                }
                if digits == 0 && c == '0' {
                    leading_zeros = true;
                    continue;
                }
            }
            buffer.push(c);
            digits += 1;
        } else if !point && c == '.' {
            i += 1;
            buffer.push('.');
            point = true;
        } else {
            break;
        }
    }
    if !leading_zeros && digits == 0 {
        return 0.0;
    }
    if matches!(at(i), 'e' | 'E') {
        buffer.push('e');
        let mut j = i + 1;
        let mut positive = true;
        match at(j) {
            '-' => {
                positive = false;
                j += 1;
            }
            '+' => j += 1,
            _ => {}
        }
        let mut exponent = 0i32;
        while at(j).is_ascii_digit() {
            let d = at(j) as i32 - '0' as i32;
            j += 1;
            if d != 0 || exponent != 0 {
                exponent = exponent.wrapping_mul(10).wrapping_add(d);
            }
        }
        let exponent = extra.wrapping_add(if positive { exponent } else { exponent.wrapping_neg() });
        if exponent < 0 {
            if exponent < f64::MIN_10_EXP - 1 {
                return if negative { -0.0 } else { 0.0 };
            }
            buffer.push('-');
        } else if exponent > f64::MAX_10_EXP + 1 {
            return if negative { f64::NEG_INFINITY } else { f64::INFINITY };
        }
        buffer.push_str(&format!("{:03}", exponent.unsigned_abs()));
    } else if extra > 0 {
        buffer.push_str(&format!("e{extra:03}"));
    }
    strtod(&buffer)
}

/// The C library's `strtod` on what `double_value` built: the longest number at its start, 0 when there is none.
fn strtod(s: &str) -> f64 {
    let body = s.strip_prefix('-').unwrap_or(s);
    let mantissa_end = body.find('e').unwrap_or(body.len());
    let mantissa = &body[..mantissa_end];
    if !mantissa.chars().any(|c| c.is_ascii_digit()) {
        return 0.0;
    }
    let sign = if s.starts_with('-') { -1.0 } else { 1.0 };
    let whole = body.parse::<f64>().or_else(|_| mantissa.parse::<f64>()).unwrap_or(0.0);
    sign * whole
}

/// `serialiseDouble`: how a `var` holding a double reads as text.
pub fn serialise_double(input: f64) -> String {
    let a = input.abs();
    if a >= 1.0e6 || a <= 1.0e-5 {
        return reduce_float(&scientific(input, 15));
    }
    if f64::from(input as i32) == input {
        return format!("{input:.1}");
    }
    let places = if a < 1.0 {
        if a >= 1.0e-3 {
            if a >= 1.0e-1 {
                16
            } else if a >= 1.0e-2 {
                17
            } else {
                18
            }
        } else if a >= 1.0e-4 {
            19
        } else {
            20
        }
    } else if a < 1.0e3 {
        if a < 1.0e1 {
            15
        } else if a < 1.0e2 {
            14
        } else {
            13
        }
    } else if a < 1.0e4 {
        12
    } else if a < 1.0e5 {
        11
    } else {
        10
    };
    reduce_float(&format!("{input:.places$}"))
}

/// `std::ostream << std::scientific << setprecision(places)`: a mantissa and an exponent of at least two digits.
fn scientific(input: f64, places: usize) -> String {
    let s = format!("{input:.places$e}");
    let (mantissa, exponent) = s.split_once('e').unwrap_or((&s, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    format!("{mantissa}e{}{:02}", if exponent < 0 { '-' } else { '+' }, exponent.unsigned_abs())
}

/// JUCE's `reduceLengthOfFloatString`: trailing zeros of the fraction and of the exponent go.
fn reduce_float(input: &str) -> String {
    let s = input.as_bytes();
    let end = s.len();
    let (mut trim_start, mut trim_end) = (end, end);
    let (mut exp_start, mut exp_end) = (end, end);
    let mut current = 0u8;
    let mut c = end;
    while c > 1 {
        c -= 1;
        current = s[c];
        if current == b'0' && c + 1 == trim_start {
            trim_start -= 1;
        } else if current == b'.' {
            if trim_start == c + 1 && trim_start != end && s[trim_start] == b'0' {
                trim_start += 1;
            }
            break;
        } else if current == b'e' || current == b'E' {
            let mut next = c + 1;
            if next != end {
                if s[next] == b'-' {
                    next += 1;
                }
                exp_start = next;
                if next != end && s[next] == b'+' {
                    next += 1;
                }
                exp_end = next;
            }
            while next != end {
                let zero = s[next] == b'0';
                next += 1;
                if !zero {
                    break;
                }
                exp_end = next;
            }
            if exp_end == end {
                exp_start = c;
            }
            trim_start = c;
            trim_end = trim_start;
        }
    }
    let part = |a: usize, b: usize| &input[a..b];
    if (trim_start != trim_end && current == b'.') || exp_start != exp_end {
        if trim_start == trim_end {
            return format!("{}{}", part(0, exp_start), part(exp_end, end));
        }
        if exp_start == exp_end {
            return format!("{}{}", part(0, trim_start), part(trim_end, end));
        }
        if trim_end == exp_start {
            return format!("{}{}", part(0, trim_start), part(exp_end, end));
        }
        return format!("{}{}{}", part(0, trim_start), part(trim_end, exp_start), part(exp_end, end));
    }
    input.to_owned()
}

/// Deepest element nesting read: JUCE has no limit (and recurses), a hostile state must not overflow the stack.
const MAX_DEPTH: usize = 64;

/// `ValueTree::fromXml(String)`: the document's element as a tree, or None when JUCE's `XmlDocument` would fail.
/// Text and CDATA are read and dropped, as a ValueTree has no text. Entities a DTD defines are not expanded.
pub fn from_xml(text: &str) -> Option<Tree> {
    let mut p = Parser { s: text.chars().filter(|&c| c != '\0').collect(), i: 0, out_of_data: false, failed: false, depth: 0 };
    if p.s.is_empty() {
        return None;
    }
    p.skip_space();
    if p.starts("<?xml") {
        let rest = p.find_from(p.i, "?>")?;
        p.i = rest + 2;
        p.skip_space();
    }
    if p.starts("<!DOCTYPE") {
        p.i += 9;
        let mut n = 1;
        while n > 0 {
            let c = p.next_char();
            if p.out_of_data {
                return None;
            }
            if c == '<' {
                n += 1;
            } else if c == '>' {
                n -= 1;
            }
        }
    }
    let root = p.element(true);
    if p.failed {
        return None;
    }
    root
}

struct Parser {
    s: Vec<char>,
    i: usize,
    out_of_data: bool,
    failed: bool,
    depth: usize,
}

impl Parser {
    fn at(&self, i: usize) -> char {
        self.s.get(i).copied().unwrap_or('\0')
    }
    fn cur(&self) -> char {
        self.at(self.i)
    }
    fn starts(&self, what: &str) -> bool {
        what.chars().enumerate().all(|(k, c)| self.at(self.i + k) == c)
    }
    fn starts_at(&self, i: usize, what: &str, ignore_case: bool) -> bool {
        what.chars().enumerate().all(|(k, c)| if ignore_case { self.at(i + k).eq_ignore_ascii_case(&c) } else { self.at(i + k) == c })
    }
    fn find_from(&self, from: usize, what: &str) -> Option<usize> {
        (from..self.s.len()).find(|&i| self.starts_at(i, what, false))
    }
    fn next_char(&mut self) -> char {
        let c = self.cur();
        if c == '\0' {
            self.out_of_data = true;
        } else {
            self.i += 1;
        }
        c
    }
    fn fail(&mut self) {
        self.failed = true;
    }
    fn is_name_char(c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.')
    }
    fn token_end(&self, from: usize) -> usize {
        let mut i = from;
        while Self::is_name_char(self.at(i)) {
            i += 1;
        }
        i
    }
    fn text(&self, a: usize, b: usize) -> String {
        self.s[a..b].iter().collect()
    }

    /// A comment or processing instruction at `i`: where it ends, and whether the input ran out first.
    fn skip_ignored(&self, i: usize) -> (usize, bool) {
        if self.at(i + 1) == '!' && self.at(i + 2) == '-' && self.at(i + 3) == '-' {
            return match self.find_from(i + 4, "-->") {
                Some(close) => (close + 3, false),
                None => (self.s.len(), true),
            };
        }
        if self.at(i + 1) == '?' {
            return match self.find_from(i + 2, "?>") {
                Some(close) => (close + 2, false),
                None => (self.s.len(), true),
            };
        }
        (i, false)
    }

    fn skip_space(&mut self) {
        loop {
            while is_space(self.cur()) {
                self.i += 1;
            }
            if self.cur() == '\0' {
                self.out_of_data = true;
                return;
            }
            if self.cur() == '<' {
                let before = self.i;
                let (next, exhausted) = self.skip_ignored(self.i);
                self.i = next;
                self.out_of_data = exhausted;
                if exhausted || next == before {
                    return;
                }
                continue;
            }
            return;
        }
    }

    fn entity(&mut self, out: &mut String) {
        self.i += 1;
        for (name, c) in [("amp;", '&'), ("quot;", '"'), ("apos;", '\''), ("lt;", '<'), ("gt;", '>')] {
            if self.starts_at(self.i, name, true) {
                self.i += name.len();
                out.push(c);
                return;
            }
        }
        if self.cur() == '#' {
            let mut code: i64 = 0;
            self.i += 1;
            if matches!(self.cur(), 'x' | 'X') {
                self.i += 1;
                let mut n = 0;
                while self.cur() != ';' {
                    let Some(h) = self.cur().to_digit(16) else { break };
                    n += 1;
                    if n > 8 {
                        break;
                    }
                    code = (code << 4) | i64::from(h);
                    self.i += 1;
                }
                self.i += 1;
            } else if self.cur().is_ascii_digit() {
                let mut n = 0;
                loop {
                    let c = self.cur();
                    if c == '\0' {
                        return;
                    }
                    if c == ';' {
                        break;
                    }
                    n += 1;
                    if n > 12 {
                        break;
                    }
                    code = code.wrapping_mul(10).wrapping_add(c as i64 - '0' as i64);
                    self.i += 1;
                }
                self.i += 1;
            } else {
                out.push('&');
                return;
            }
            self.i = self.i.min(self.s.len());
            if let Some(c) = char::from_u32(code as u32).filter(|&c| c != '\0') {
                out.push(c);
            }
            return;
        }
        match (self.i..self.s.len()).find(|&k| self.s[k] == ';') {
            None => {
                self.out_of_data = true;
                out.push('&');
            }
            Some(close) => {
                // shortcut: entities a DTD defines are not looked up; JUCE expands them. No patch uses a DTD.
                out.push('&');
                out.push_str(&self.text(self.i, close));
                self.i = close + 1;
            }
        }
    }

    fn quoted(&mut self, out: &mut String) {
        let quote = self.next_char();
        while !self.out_of_data {
            let c = self.next_char();
            if c == quote {
                break;
            }
            if !self.out_of_data {
                self.i -= 1;
            }
            if c == '&' {
                self.entity(out);
            } else {
                loop {
                    let c = self.cur();
                    if c == quote {
                        self.i += 1;
                        return;
                    }
                    if c == '&' {
                        break;
                    }
                    if c == '\0' {
                        self.fail();
                        self.out_of_data = true;
                        break;
                    }
                    out.push(c);
                    self.i += 1;
                }
            }
        }
    }

    fn element(&mut self, children: bool) -> Option<Tree> {
        self.skip_space();
        if self.out_of_data || self.cur() != '<' {
            return None;
        }
        self.i += 1;
        let mut end = self.token_end(self.i);
        if end == self.i {
            self.skip_space();
            end = self.token_end(self.i);
            if end == self.i {
                self.fail();
                return None;
            }
        }
        let mut node = Tree::new(&self.text(self.i, end));
        self.i = end;
        loop {
            self.skip_space();
            let c = self.cur();
            if c == '/' && self.at(self.i + 1) == '>' {
                self.i += 2;
                break;
            }
            if c == '>' {
                self.i += 1;
                if children {
                    self.children(&mut node);
                }
                break;
            }
            if Self::is_name_char(c) {
                let name_end = self.token_end(self.i);
                let name = self.text(self.i, name_end);
                self.i = name_end;
                self.skip_space();
                if self.next_char() == '=' {
                    self.skip_space();
                    if matches!(self.cur(), '"' | '\'') {
                        let mut value = String::new();
                        self.quoted(&mut value);
                        // shortcut: a "base64:" attribute stays text; JUCE decodes it to binary. No patch holds one.
                        node.props.push((name, Var::Str(value)));
                        continue;
                    }
                } else {
                    self.fail();
                    return Some(node);
                }
            } else if !self.out_of_data {
                self.fail();
            }
            break;
        }
        Some(node)
    }

    fn children(&mut self, parent: &mut Tree) {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.fail();
            self.out_of_data = true;
            return;
        }
        loop {
            let before_space = self.i;
            self.skip_space();
            if self.out_of_data {
                self.fail();
                break;
            }
            if self.cur() == '<' {
                if self.at(self.i + 1) == '/' {
                    if let Some(close) = (self.i..self.s.len()).find(|&k| self.s[k] == '>') {
                        self.i = close + 1;
                    }
                    break;
                }
                if self.at(self.i + 1) == '!' && self.starts_at(self.i + 2, "[CDATA[", false) {
                    self.i += 9;
                    match self.find_from(self.i, "]]>") {
                        Some(close) => self.i = close + 3,
                        None => {
                            self.fail();
                            self.out_of_data = true;
                        }
                    }
                } else {
                    match self.element(true) {
                        Some(n) => parent.children.push(n),
                        None => break,
                    }
                }
            } else {
                self.i = before_space;
                loop {
                    let c = self.cur();
                    if c == '<' {
                        let before = self.i;
                        let (next, exhausted) = self.skip_ignored(self.i);
                        self.i = next;
                        self.out_of_data = exhausted;
                        if exhausted {
                            self.fail();
                            self.depth -= 1;
                            return;
                        }
                        if next == before {
                            break;
                        }
                        continue;
                    }
                    if c == '\0' {
                        self.fail();
                        self.out_of_data = true;
                        self.depth -= 1;
                        return;
                    }
                    if c == '&' {
                        // Text is dropped; only an entity defined by a DTD could expand to markup, and none is.
                        self.entity(&mut String::new());
                        if self.out_of_data {
                            self.fail();
                            self.depth -= 1;
                            return;
                        }
                    } else {
                        while !matches!(self.cur(), '<' | '&' | '\0') {
                            self.i += 1;
                        }
                        if self.cur() == '\0' {
                            self.fail();
                            self.out_of_data = true;
                            self.depth -= 1;
                            return;
                        }
                    }
                }
            }
        }
        self.depth -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclosed_entities_fail_fast() {
        // Each `&` without a `;` used to search the rest of the text for one: quadratic.
        let text = format!("<A>{}", "&".repeat(200_000));
        let start = std::time::Instant::now();
        assert!(from_xml(&text).is_none());
        assert!(start.elapsed().as_secs_f64() < 1.0, "{:?}", start.elapsed());
    }

    #[test]
    fn juce_serialise_double() {
        // JUCE 9's own expectations (juce_String.cpp, "Serialisation"), and what the presets hold.
        for (v, s) in [
            (364.0, "364.0"),
            (1e7, "1.0e7"),
            (12345678901.0, "1.2345678901e10"),
            (1234567890123456.7, "1.234567890123457e15"),
            (12345678.901234567, "1.234567890123457e7"),
            (1234567.8901234567, "1.234567890123457e6"),
            (123456.78901234567, "123456.7890123457"),
            (12345.678901234567, "12345.67890123457"),
            (1234.5678901234567, "1234.567890123457"),
            (123.45678901234567, "123.4567890123457"),
            (12.345678901234567, "12.34567890123457"),
            (1.2345678901234567, "1.234567890123457"),
            (0.12345678901234567, "0.1234567890123457"),
            (0.012345678901234567, "0.01234567890123457"),
            (0.0012345678901234567, "0.001234567890123457"),
            (0.00012345678901234567, "0.0001234567890123457"),
            (0.000012345678901234567, "0.00001234567890123457"),
            (0.0000012345678901234567, "1.234567890123457e-6"),
            (0.00000012345678901234567, "1.234567890123457e-7"),
        ] {
            assert_eq!(serialise_double(v), s, "{v}");
            assert_eq!(serialise_double(-v), format!("-{s}"), "-{v}");
        }
    }

    #[test]
    fn juce_reduce() {
        // JUCE 9's own expectations (juce_String.cpp, "Float trimming").
        for (a, b) in [
            ("1", "1"),
            ("1.0", "1.0"),
            ("-1", "-1"),
            ("-100", "-100"),
            ("110", "110"),
            ("9090", "9090"),
            ("1000.0", "1000.0"),
            ("-1.00", "-1.0"),
            ("1.20", "1.2"),
            ("1.300", "1.3"),
            ("1.301", "1.301"),
            ("1e", "1"),
            ("-1e+", "-1"),
            ("1e-", "1"),
            ("1e0", "1"),
            ("1e+0", "1"),
            ("1e-0", "1"),
            ("1e000", "1"),
            ("1e+000", "1"),
            ("-1e-000", "-1"),
            ("1e100", "1e100"),
            ("100e100", "100e100"),
            ("100.0e0100", "100.0e100"),
            ("-1e1", "-1e1"),
            ("1e10", "1e10"),
            ("-1e+10", "-1e10"),
            ("1e-10", "1e-10"),
            ("1e0010", "1e10"),
            ("1e-0010", "1e-10"),
            ("1e-1", "1e-1"),
            ("-1.0e1", "-1.0e1"),
            ("1.0e-1", "1.0e-1"),
            ("1.00e-1", "1.0e-1"),
            ("1.001e1", "1.001e1"),
            ("1.010e+1", "1.01e1"),
            ("-1.1000e1", "-1.1e1"),
        ] {
            assert_eq!(reduce_float(a), b, "{a}");
        }
        for (v, b) in [
            (1.0, "1.0"),
            (1.1, "1.1"),
            (1.01, "1.01"),
            (0.76378, "7.6378e-1"),
            (-10.0, "-1.0e1"),
            (10.01, "1.001e1"),
            (10691.01, "1.069101e4"),
            (0.0123, "1.23e-2"),
            (-3.7e-27, "-3.7e-27"),
            (1e40, "1.0e40"),
        ] {
            assert_eq!(reduce_float(&scientific(v, 15)), b, "{v}");
        }
    }

    #[test]
    fn numbers_read_as_juce_reads_them() {
        assert_eq!(double_value("0.69999998807907104"), 0.7f32 as f64);
        assert_eq!(double_value("  -1.5e3x"), -1500.0);
        assert_eq!(double_value("abc"), 0.0);
        assert_eq!(double_value("."), 0.0);
        assert_eq!(double_value("1e999"), f64::INFINITY);
        assert!(double_value("nan").is_nan());
        assert_eq!(double_value("0.1234567890123456789999"), "0.123456789012345678".parse::<f64>().unwrap());
        assert_eq!(int_value(" 12.9"), 12);
        assert_eq!(int_value("-7x"), -7);
        assert_eq!(int_value("+7"), 0);
        assert_eq!(int_value("99999999999"), 99999999999u64 as u32 as i32);
    }

    #[test]
    fn xml_round_trip() {
        let mut t = Tree::new("MODULAR_PATCH");
        t.set("name", Var::Str("A & \"B\" <c>\né".into())).set("voices", Var::Int(8));
        let mut m = Tree::new("MODULE");
        for k in 0..12 {
            m.set(&format!("param{k}"), Var::Double(0.25 * k as f64));
        }
        t.children.push(m);
        let xml = t.to_xml();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n\r\n<MODULAR_PATCH name=\"A &amp; &quot;B&quot; &lt;c&gt;&#10;&#233;\""));
        assert!(xml.contains("\r\n          param"), "{xml}");
        let back = from_xml(&xml).unwrap();
        assert_eq!(back.text("name"), "A & \"B\" <c>\né");
        assert_eq!(back.children[0].float("param3", 0.0), 0.75);
        assert_eq!(back.to_xml(), xml);
    }

    #[test]
    fn hostile_xml_is_refused_without_panicking() {
        assert!(from_xml("").is_none());
        assert!(from_xml("<A><B>").is_none());
        assert!(from_xml("<A b=\"1></A>").is_none());
        assert!(from_xml(&"<A>".repeat(100_000)).is_none());
        assert!(from_xml("<A b='&#xFFFFFFFFF;' c=\"&#99999999999999;\" d=\"&bogus;\"/>").is_some());
        assert_eq!(from_xml("<!-- c --><A x=\"1\">text &amp; <![CDATA[x]]><B/></A>").unwrap().children.len(), 1);
        assert!(from_xml("<A>&lt;B/&gt;</A>").unwrap().children.is_empty());
    }
}
