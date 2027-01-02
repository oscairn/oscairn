// SPDX-License-Identifier: AGPL-3.0-or-later
//! Layout control `style` variants (RFC 0051 / #983): valid styles parse and populate `Item::style`,
//! omitted `style` stays `None`, invalid or misplaced styles are refused, and `docs/layout-file.schema.json`
//! stays in sync with `SWITCH_STYLES`, `LIST_STYLES`, and `SLIDER_STYLES`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_layout::{check, read, Param, LIST_STYLES, SLIDER_STYLES, SWITCH_STYLES};

fn param(id: u32, name: &str, stepped: bool) -> Param {
    Param { id, name: name.into(), module: "M".into(), field: String::new(), index: 0, stepped, view: 0, hidden: false }
}

fn layout_with(elements: &str) -> String {
    format!(
        r#"{{"format":"oscairn.layout","version":2,"screen":{{"mode":"full","min":{{"width":400,"height":200}}}},"pages":[{{"id":"p","title":"P","elements":[{elements}]}}]}}"#
    )
}

#[test]
fn valid_control_styles_parse_and_preserve_default() {
    let ps = vec![param(1, "Sw", true), param(2, "List", true), param(3, "Sl", false)];

    for &s in &SWITCH_STYLES {
        let json = layout_with(&format!(r#"{{"element":"switch","parameter":{{"id":1}},"style":"{s}"}}"#));
        let l = read(json.as_bytes(), "t.json", &ps).unwrap_or_else(|e| panic!("switch style {s}: {e}"));
        assert_eq!(l.pages[0].items[0].style, Some(s));
    }
    for &s in &LIST_STYLES {
        let json = layout_with(&format!(r#"{{"element":"list","parameter":{{"id":2}},"style":"{s}"}}"#));
        let l = read(json.as_bytes(), "t.json", &ps).unwrap_or_else(|e| panic!("list style {s}: {e}"));
        assert_eq!(l.pages[0].items[0].style, Some(s));
    }
    for &s in &SLIDER_STYLES {
        let json = layout_with(&format!(r#"{{"element":"slider","parameter":{{"id":3}},"style":"{s}"}}"#));
        let l = read(json.as_bytes(), "t.json", &ps).unwrap_or_else(|e| panic!("slider style {s}: {e}"));
        assert_eq!(l.pages[0].items[0].style, Some(s));
    }

    // Omitting style leaves it as None (existing default untouched).
    let json = layout_with(r#"{"element":"switch","parameter":{"id":1}},{"element":"list","parameter":{"id":2}},{"element":"slider","parameter":{"id":3}}"#);
    let l = read(json.as_bytes(), "t.json", &ps).unwrap();
    assert!(l.pages[0].items.iter().all(|i| i.style.is_none()));
}

#[test]
fn invalid_and_misplaced_styles_are_refused() {
    let ps = vec![param(1, "Sw", true), param(2, "List", true), param(3, "Sl", false), param(4, "Kn", false)];

    let bad_cases = [
        (r#"{"element":"switch","parameter":{"id":1},"style":"nope"}"#, "is not a switch style"),
        (r#"{"element":"list","parameter":{"id":2},"style":"pill"}"#, "is not a list style"),
        (r#"{"element":"slider","parameter":{"id":3},"style":"rocker"}"#, "is not a slider style"),
        (r#"{"element":"knob","parameter":{"id":4},"style":"bar"}"#, "is a field the format does not define for a knob"),
        (r#"{"element":"button","parameter":{"id":1},"style":"led"}"#, "is a field the format does not define for a button"),
        (r#"{"element":"switch","parameter":{"id":1},"style":123}"#, "is not a string"),
    ];
    for (el, expected) in bad_cases {
        let json = layout_with(el);
        let err = check(json.as_bytes(), "t.json", &ps).expect_err(&format!("expected failure for {el}"));
        assert!(err.contains(expected), "expected '{expected}' in '{err}'");
    }
}

#[test]
fn schema_styles_match_code_constants() {
    let schema_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/layout-file.schema.json");
    let raw = std::fs::read_to_string(&schema_path).expect("read layout-file.schema.json");
    let doc = oscairn_layout::json::parse(raw.as_bytes()).expect("valid JSON schema");
    let all_of = match doc.member("$defs").and_then(|d| d.member("element")).and_then(|e| e.member("allOf")) {
        Some(oscairn_layout::json::Value::Array(a)) => a,
        _ => panic!("missing $defs/element/allOf"),
    };
    let find_enum = |kind: &str| -> Vec<String> {
        for rule in all_of {
            let is_kind = rule
                .member("if")
                .and_then(|i| i.member("properties"))
                .and_then(|p| p.member("element"))
                .and_then(|e| e.member("const"))
                .is_some_and(|c| matches!(c, oscairn_layout::json::Value::String(s) if s == kind));
            if !is_kind {
                continue;
            }
            if let Some(oscairn_layout::json::Value::Array(vals)) = rule
                .member("then")
                .and_then(|t| t.member("properties"))
                .and_then(|p| p.member("style"))
                .and_then(|s| s.member("enum"))
            {
                return vals
                    .iter()
                    .filter_map(|v| match v {
                        oscairn_layout::json::Value::String(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect();
            }
        }
        panic!("missing schema style enum for {kind}");
    };
    assert_eq!(find_enum("switch"), SWITCH_STYLES.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
    assert_eq!(find_enum("list"), LIST_STYLES.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
    assert_eq!(find_enum("slider"), SLIDER_STYLES.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
}
