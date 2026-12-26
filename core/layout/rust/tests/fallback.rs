// SPDX-License-Identifier: AGPL-3.0-or-later
//! A widget's `fallback` (RFC 0051, #914): one element at the widget's place, or a list of 1 to 128 at their own.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oscairn_layout::{check, read, LayoutPage, Param, Place};

fn params(n: u32) -> Vec<Param> {
    (1..=n).map(|id| Param { id, name: format!("P{id}"), module: format!("M{id}"), ..Param::default() }).collect()
}

fn knob(id: u32, more: &str) -> String {
    format!(r#"{{"element":"knob","parameter":{{"id":{id}}}{more}}}"#)
}

fn widget(fallback: &str) -> String {
    format!(r#"{{"element":"widget","source":"widgets/w.slint","component":"W","api":1,"place":{{"x":2,"y":1,"w":4,"h":2}},"fallback":{fallback}}}"#)
}

fn file(elements: &[String]) -> String {
    format!(
        r#"{{"format":"oscairn.layout","version":2,"screen":{{"mode":"full","min":{{"width":1,"height":1}}}},"pages":[{{"id":"p","elements":[{}]}}]}}"#,
        elements.join(",")
    )
}

fn page(elements: &[String]) -> LayoutPage {
    read(file(elements).as_bytes(), "f.json", &params(6)).unwrap().pages.remove(0)
}

const HERE: Place = Place { x: 2, y: 1, w: 4, h: 2 };

#[test]
fn a_list_is_the_widgets_items_and_labels_and_nothing_after_it() {
    let list = format!(
        r#"[{},{{"element":"label","text":"Upper","place":{{"x":3,"y":1,"w":1,"h":1}}}},{{"element":"range","parameter":{{"id":2}},"high":{{"id":3}}}},{}]"#,
        knob(1, r#","place":{"x":2,"y":1,"w":1,"h":1}"#),
        knob(4, "")
    );
    let p = page(&[knob(6, ""), widget(&list), knob(5, ""), widget(&knob(6, ""))]);
    assert_eq!(p.items.iter().map(|i| i.param).collect::<Vec<_>>(), [5, 0, 1, 3, 4, 5]);
    assert_eq!((p.widgets[0].items.clone(), p.widgets[0].labels.clone()), (1..4, 0..1));
    assert_eq!((p.widgets[1].items.clone(), p.widgets[1].labels.clone()), (5..6, 1..1));
    // Each at its own place: one without is flowed, not put over the others at the widget's.
    assert_eq!(p.items[1..4].iter().map(|i| i.place).collect::<Vec<_>>(), [Some(Place { x: 2, y: 1, w: 1, h: 1 }), None, None]);
}

#[test]
fn a_single_fallback_takes_the_widgets_place() {
    let p = page(&[widget(&knob(1, "")), widget(&knob(2, r#","place":{"x":0,"y":0,"w":1,"h":1}"#))]);
    assert_eq!(p.items.iter().map(|i| i.place).collect::<Vec<_>>(), [Some(HERE), Some(Place { x: 0, y: 0, w: 1, h: 1 })]);
}

/// A heading in the list is over the list's controls alone: the page's own goes on after the widget.
#[test]
fn a_lists_heading_ends_with_it() {
    let label = |text: &str| format!(r#"{{"element":"label","text":"{text}"}}"#);
    let p = page(&[label("Page"), widget(&format!("[{},{},{}]", knob(1, ""), label("Upper"), knob(2, ""))), knob(3, "")]);
    assert_eq!(p.items.iter().map(|i| i.heading.as_str()).collect::<Vec<_>>(), ["Page", "Upper", "Page"]);
}

#[test]
fn a_list_holds_1_to_128_controls_labels_and_views() {
    let ps = params(6);
    let of = |n: usize| file(&[widget(&format!("[{}]", vec![knob(1, ""); n].join(",")))]);
    for n in [1, 128] {
        assert_eq!(check(of(n).as_bytes(), "f.json", &ps), Ok(()));
    }
    let at = "f.json/pages/0/elements/0/fallback";
    let kinds = "is not a control, a label or a view";
    let mut cases = vec![(of(0), format!("{at} {kinds}")), (of(129), format!("{at} holds more than 128 elements"))];
    for bad in [
        widget(&knob(1, "")).as_str(),
        r#"{"element":"table","id":"t","rows":1,"columns":[]}"#,
        r#"{"element":"detail","from":"t","elements":[]}"#,
        r#"{"element":"selection","id":"s","count":2}"#,
        r#"{"element":"item-picker","id":"m","type":"org.example.model"}"#,
        r#"{"element":"keyboard","place":{"x":0,"y":0,"w":1,"h":1}}"#,
        r#"{"element":"image","source":"a.png"}"#,
        "[]",
        "1",
    ] {
        cases.push((file(&[widget(&format!("[{},{bad}]", knob(1, "")))]), format!("{at}/1 {kinds}")));
    }
    // Each element is checked as itself.
    cases.push((file(&[widget(&format!("[{},{}]", knob(1, ""), knob(99, "")))]), format!("{at}/1/parameter resolves to no parameter with id 99")));
    for (text, want) in cases {
        assert_eq!(check(text.as_bytes(), "f.json", &ps), Err(want), "{text}");
        assert!(read(text.as_bytes(), "f.json", &ps).is_err(), "{text}");
    }
}
