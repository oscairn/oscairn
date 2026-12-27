// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hostile layouts the C++ check cannot be recorded on (it would hang, or its answer is undefined behavior), and
//! byte noise over a valid layout: the reader answers each at once and never panics.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oscairn_layout::{check, key_twice, read, Param, MAX_ITEMS};
use std::time::{Duration, Instant};

fn params() -> Vec<Param> {
    let mut ps = vec![Param { id: 1, name: "Master".into(), module: "Master".into(), ..Param::default() }];
    for op in 1..=8u32 {
        ps.push(Param {
            id: 10 + op,
            name: format!("Level {op}"),
            module: format!("OP{op}"),
            field: "operatorLevel".into(),
            index: u64::from(op),
            view: 1,
            ..Param::default()
        });
    }
    ps
}

fn layout(elements: &str) -> String {
    format!(r#"{{"format":"oscairn.layout","version":1,"screen":{{"mode":"full","min":{{"width":1,"height":1}}}},"pages":[{{"elements":[{elements}]}}]}}"#)
}

/// Both answers, each within a second.
fn answer(text: &str) -> (Result<(), String>, Result<usize, String>) {
    let start = Instant::now();
    let checked = check(text.as_bytes(), "h.json", &params());
    let drawn = read(text.as_bytes(), "h.json", &params()).map(|l| l.pages.iter().map(|p| p.items.len()).sum());
    assert!(start.elapsed() < Duration::from_secs(1), "{:?} for {}", start.elapsed(), &text[..text.len().min(200)]);
    (checked, drawn)
}

const TABLE: &str = r#"{"element":"table","id":"t","rows":64,"columns":[]}"#;

#[test]
fn details_inside_details_are_checked_once() {
    // Each detail repeats its elements for each of its table's 64 rows: nested twelve deep, 64^12 walks in the C++.
    let mut detail = r#"{"element":"knob","parameter":{"id":1}}"#.to_string();
    for _ in 0..12 {
        detail = format!(r#"{{"element":"detail","from":"t","elements":[{detail}]}}"#);
    }
    let (checked, drawn) = answer(&layout(&format!("{TABLE},{detail}")));
    assert_eq!(checked, Ok(()));
    assert_eq!(drawn, Ok(0), "a detail draws its controls, not the details in it");
    // The innermost one wrong: refused, at its path.
    let bad = detail.replace(r#"{"id":1}"#, r#"{"id":2}"#);
    let (checked, _) = answer(&layout(&format!("{TABLE},{bad}")));
    assert!(checked.unwrap_err().ends_with("/elements/0/parameter resolves to no parameter with id 2"));
}

#[test]
fn a_table_of_many_rows() {
    // One parameter on every row of 10^18: the C++ resolves it 10^18 times; the same row each time, so once here.
    let (checked, drawn) = answer(&layout(r#"{"element":"table","id":"t","rows":1000000000000000000,"columns":[{"parameter":{"id":1}}]}"#));
    assert_eq!(checked, Ok(()));
    assert_eq!(drawn, Err(format!("h.json draws more than {MAX_ITEMS} controls")), "too many to draw");
    // {i} on each row: past one more row than there are parameters, a row names none.
    let (checked, _) = answer(&layout(
        r#"{"element":"table","id":"t","rows":1000000000000000000,"columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]}"#,
    ));
    assert_eq!(checked.unwrap_err(), r#"h.json/pages/0/elements/0/columns/0/parameter resolves to no parameter "OP9"/operatorLevel/9"#);
    // No columns: nothing to draw, however many rows.
    let (checked, drawn) = answer(&layout(r#"{"element":"table","id":"t","rows":1000000000000000000,"columns":[]}"#));
    assert_eq!((checked, drawn), (Ok(()), Ok(0)));
}

#[test]
fn many_views_of_many_parameters() {
    let views = vec![r#"{"element":"view","name":"fm"}"#; 10000].join(",");
    let (checked, drawn) = answer(&layout(&views));
    assert_eq!(checked, Ok(()));
    assert_eq!(drawn, Err(format!("h.json draws more than {MAX_ITEMS} controls")));
}

#[test]
fn numbers_past_a_long_long() {
    // 2^63: the arm64 C++ saturates it to the largest long long and takes it as whole (x86 does not); a place there
    // overflows the C++'s sum, which wraps and fits. Here it does not fit.
    for place in [r#"{"x":9223372036854775808,"y":0,"w":1,"h":1}"#, r#"{"x":9007199254740992000,"y":0,"w":9007199254740992000,"h":1}"#] {
        let (checked, drawn) = answer(&layout(&format!(r#"{{"element":"label","place":{place}}}"#)));
        assert_eq!(checked.unwrap_err(), "h.json/pages/0/elements/0/place does not fit the screen's grid (12 by 8 cells)");
        assert!(drawn.is_err());
    }
    let (checked, _) = answer(&layout(r#"{"element":"knob","parameter":{"id":9223372036854775808}}"#));
    assert_eq!(checked.unwrap_err(), "h.json/pages/0/elements/0/parameter \"id\" is not a parameter id");
}

#[test]
fn byte_noise_never_panics() {
    let seed = layout(&format!(
        r#"{TABLE},{{"element":"detail","from":"t","elements":[{{"element":"range","parameter":{{"id":1}},"high":{{"module":"OP{{i}}","field":"operatorLevel","index":"{{i}}"}}}}]}},{{"element":"button","icon":"edit","parameter":{{"id":1}},"place":{{"x":0,"y":0,"w":1,"h":1}},"visible":{{"table":"t","rows":[1]}}}}"#
    ));
    let bytes = seed.as_bytes();
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    const NOISE: &[u8] = b"{}[]\":,0123456789.-e{i}x \\\xff";
    for _ in 0..20000 {
        let mut text = bytes.to_vec();
        for _ in 0..1 + next() % 4 {
            let at = (next() % text.len() as u64) as usize;
            match next() % 3 {
                0 => text[at] = NOISE[(next() % NOISE.len() as u64) as usize],
                1 => {
                    text.remove(at);
                }
                _ => text.insert(at, NOISE[(next() % NOISE.len() as u64) as usize]),
            }
        }
        let _ = check(&text, "n.json", &params());
        let _ = read(&text, "n.json", &params());
    }
}

/// An object of many keys is checked for a key given twice in about the time it takes to read.
#[test]
fn many_keys_at_once() {
    let keys: String = (0..50_000).map(|i| format!(r#","k{i}":0"#)).collect();
    let text = layout(TABLE).replacen('{', &format!("{{\"z\":0{keys},"), 1);
    let start = Instant::now();
    assert_eq!(key_twice(text.as_bytes()), None);
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
}

/// Only text the check would read is looked through for a key given twice: deeper than it reads is not.
#[test]
fn key_twice_reads_no_deeper_than_the_check() {
    let deep = format!(r#"{{"a":1,"a":2,"b":{}{}}}"#, "[".repeat(41), "]".repeat(41));
    assert_eq!(key_twice(deep.as_bytes()), None);
    assert_eq!(key_twice(br#"{"a":1,"a":2}"#).as_deref(), Some(r#" has "a" twice"#));
}

/// A palette names a bounded number of colors.
#[test]
fn a_palette_of_many_colors_is_refused() {
    let colors = |n: usize| (0..n).map(|i| format!(r##""c{i}":"#102030""##)).collect::<Vec<_>>().join(",");
    let with = |n| layout(TABLE).replacen('{', &format!(r#"{{"palette":{{{}}},"#, colors(n)), 1);
    assert_eq!(check(with(64).as_bytes(), "h.json", &params()), Ok(()));
    assert_eq!(check(with(65).as_bytes(), "h.json", &params()), Err("h.json/palette has more than 64 colors".into()));
}
