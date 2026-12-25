// SPDX-License-Identifier: AGPL-3.0-or-later
//! Parameters that are hidden now (`CLAP_PARAM_IS_HIDDEN`, #909): a file may refer to them, and a page or nested page whose
//! controls are all of hidden parameters is left out of what is drawn.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oscairn_layout::{check, read, Layout, Param};

/// Parameters 1 to 6, those of `hidden` hidden.
fn params(hidden: &[u32]) -> Vec<Param> {
    (1..=6).map(|id| Param { id, name: format!("P{id}"), stepped: true, hidden: hidden.contains(&id), ..Param::default() }).collect()
}

fn page(title: &str, elements: &str) -> String {
    format!(r#"{{"id":"{title}","title":"{title}","elements":[{elements}]}}"#)
}

fn parent(title: &str, pages: &[String]) -> String {
    format!(r#"{{"id":"{title}","title":"{title}","pages":[{}]}}"#, pages.join(","))
}

fn knob(id: u32) -> String {
    format!(r#"{{"element":"knob","parameter":{{"id":{id}}}}}"#)
}

fn drawn(pages: &[String], hidden: &[u32]) -> Layout {
    let text = format!(r#"{{"format":"oscairn.layout","version":2,"screen":{{"mode":"full","min":{{"width":1,"height":1}}}},"pages":[{}]}}"#, pages.join(","));
    assert_eq!(check(text.as_bytes(), "h.json", &params(hidden)), Ok(()));
    read(text.as_bytes(), "h.json", &params(hidden)).unwrap()
}

fn titles(l: &Layout) -> Vec<&str> {
    l.pages.iter().map(|p| p.title.as_str()).collect()
}

#[test]
fn a_page_of_hidden_controls_alone_is_left_out() {
    let pages = [page("A", &knob(1)), page("B", &format!(r#"{{"element":"label","text":"Reeds"}},{},{}"#, knob(2), knob(3))), page("C", ""), page("D", &knob(4))];
    assert_eq!(titles(&drawn(&pages, &[])), ["A", "B", "C", "D"]);
    assert_eq!(titles(&drawn(&pages, &[2])), ["A", "B", "C", "D"], "one control is left on B");
    let l = drawn(&pages, &[2, 3]);
    assert_eq!(titles(&l), ["A", "C", "D"], "a page the file leaves empty stays");
    assert_eq!(l.pages[2].items[0].param, 3, "a parameter's place in the list is the same");
    assert!(titles(&drawn(&pages[..2], &[1, 2, 3])).is_empty(), "none left");
}

#[test]
fn nested_pages_close_up_and_a_parent_goes_with_its_last() {
    let pages = [
        parent("Great", &[page("Flues", &knob(1)), page("Reeds", &knob(2)), page("Mixtures", &knob(3))]),
        parent("Swell", &[parent("Low", &[page("L1", &knob(4)), page("L2", &knob(5))]), page("High", &knob(6))]),
    ];
    let l = drawn(&pages, &[2]);
    assert_eq!(l.pages[0].tabs, ["Flues", "Mixtures"]);
    assert_eq!(l.pages[0].items.iter().map(|i| (i.param, i.tab)).collect::<Vec<_>>(), [(0, Some(0)), (2, Some(1))]);
    let l = drawn(&pages, &[4]);
    assert_eq!((l.pages[1].tabs.join(" "), &l.pages[1].groups), ("L2 High".into(), &vec![("Low".into(), 0..1), ("High".into(), 1..2)]));
    let l = drawn(&pages, &[4, 5]);
    assert_eq!((l.pages[1].tabs.join(" "), l.pages[1].groups.len()), ("High".into(), 0), "no third level is left");
    assert_eq!(titles(&drawn(&pages, &[1, 2, 3])), ["Swell"]);
}

#[test]
fn what_the_host_draws_for_hidden_controls_goes_with_them_and_a_picker_or_a_widget_stays() {
    let selection = |id: &str| format!(r#"{{"element":"selection","id":"{id}","count":2}}"#);
    let detail = |from: &str, id: u32| format!(r#"{{"element":"detail","from":"{from}","elements":[{}]}}"#, knob(id));
    let pages = [page("A", &format!("{},{}", selection("a"), detail("a", 1))), page("B", &format!("{},{}", selection("b"), detail("b", 2)))];
    let l = drawn(&pages, &[1]);
    assert_eq!(titles(&l), ["B"], "a selection alone chooses nothing");
    assert_eq!(l.selections.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b"]);
    assert_eq!(l.pages[0].items[0].param, 6, "B's selection is the first after the parameters");

    let led = r#"{"element":"led","feed":"f","place":{"x":0,"y":0,"w":1,"h":1}}"#;
    let l = drawn(&[parent("P", &[page("A", &format!("{led},{}", knob(1))), page("B", &knob(2))])], &[1]);
    assert_eq!((l.pages[0].tabs.join(" "), l.pages[0].leds.len()), ("B".into(), 0), "a light goes with its page");

    let picker = r#"{"element":"item-picker","id":"m","type":"org.test.item"}"#;
    assert_eq!(titles(&drawn(&[page("A", &format!("{picker},{}", knob(1)))], &[1])), ["A"], "an item picker is a control");
    let widget = |bound: &str| {
        let place = r#""place":{"x":0,"y":0,"w":1,"h":1}"#;
        page("W", &format!(r#"{{"element":"widget","source":"widgets/w.slint","component":"W","api":1,"parameters":[{bound}],"fallback":{},{place}}}"#, knob(1)))
    };
    assert_eq!(titles(&drawn(&[widget(r#"{"id":1},{"id":2}"#)], &[1])), ["W"], "one bound parameter shows");
    assert!(titles(&drawn(&[widget(r#"{"id":1},{"id":2}"#)], &[1, 2])).is_empty());
    assert_eq!(titles(&drawn(&[widget("")], &[1])), ["W"], "a widget that binds nothing draws its own");
}
