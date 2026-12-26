// SPDX-License-Identifier: AGPL-3.0-or-later
//! The JSON that profiles and app manifests are read with: files from outside, so what is not JSON is refused, never a panic.

use oscairn_hosts_common::json::{self, parse};

fn written(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    json::write(&parse(text).unwrap_or_else(|_| panic!("{:?} is refused", String::from_utf8_lossy(text))), &mut out);
    out
}

#[test]
fn documents_are_read_and_written_back() {
    let cases: [(&[u8], &[u8]); 10] = [
        (b"{}", b"{}"),
        (b" [ [ [ 1 ] ] ] ", b"[[[1]]]"),
        // Of a repeated name the last value, in the first one's place.
        (b"{\"a\":[true,false,null,1,-2,1.5],\"b\":2,\"a\":\"last\"}", b"{\"a\":\"last\",\"b\":2}"),
        (b"[\"\\u0041\\u00e9\\u20ac\\ud83d\\udd25\"]", "[\"A\u{e9}\u{20ac}\u{1f525}\"]".as_bytes()),
        (b"[\"q\\\" s\\\\ \\/ \\n\"]", b"[\"q\\\" s\\\\ / \\u000a\"]"),
        (b"[\"raw \x80\xff\"]", b"[\"raw \x80\xff\"]"), // bytes that are not UTF-8 are kept
        (b"[-2147483648,2147483647,2147483648]", b"[-2147483648,2147483647,2147483648]"),
        (b"[0.0001,0.00001,100000.0,1e5,1.2e-6]", b"[1e-04,1e-05,1e+05,1e+05,1.2e-06]"),
        (b"[1.2345678901234567,1e20]", b"[1.2345678901234567,1e+20]"),
        (b"[1e-999]", b"[0]"),
    ];
    for (text, expected) in cases {
        assert_eq!(String::from_utf8_lossy(&written(text)), String::from_utf8_lossy(expected));
        assert_eq!(written(text), expected);
    }
}

#[test]
fn only_a_whole_number_in_range_is_an_int() {
    let first = |text: &str| parse(text.as_bytes()).unwrap().at(0).clone();
    assert!(first("[2147483647]").is_int() && first("[-2147483648]").is_int());
    for text in ["[2147483648]", "[-2147483649]", "[1.0]", "[1e3]", "[\"1\"]", "[true]"] {
        assert!(!first(text).is_int(), "{text}");
    }
    assert_eq!(first("[2147483647.5]").as_int(), i32::MAX);
}

#[test]
fn what_is_not_json_is_refused() {
    let cases: [&[u8]; 25] = [
        b"",
        b"null",
        b"true",
        b"{",
        b"{} x",
        b"[1,]",
        b"{\"a\":1,}",
        b"[01]",
        b"[1.]",
        b"[.1]",
        b"[1e]",
        b"[1e+2x]",
        b"[-]",
        b"{\"a\" 1}",
        b"{\"a\":1 \"b\":2}",
        b"{\"a\"}",
        b"{1:2}",
        b"[1}",
        b"[\"\\uD800\"]",
        b"[\"\\uDC00\"]",
        b"[\"\\uD800\\u0041\"]",
        b"[\"\\x\"]",
        b"[\"unterminated]",
        b"[\"line\nbreak\"]",
        b"[\"nul\0byte\"]",
    ];
    for text in cases {
        assert!(parse(text).is_err(), "{:?} is read", String::from_utf8_lossy(text));
    }
}

/// Read, written and dropped without recursion, so without the stack's end.
#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    let depth = 100_000;
    let text = [vec![b'['; depth], vec![b']'; depth]].concat();
    assert_eq!(written(&text), text);
}
