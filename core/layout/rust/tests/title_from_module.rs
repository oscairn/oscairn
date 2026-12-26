// SPDX-License-Identifier: AGPL-3.0-or-later
//! A page's `titleFromModule` (#909): its title is the last part of the module path of its first parameter that is not hidden,
//! and its `title` where there is none.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oscairn_layout::{check, read, Layout, Param};

/// Parameters 1 to 6 of these modules, those of `hidden` hidden.
fn params(modules: [&str; 6], hidden: &[u32]) -> Vec<Param> {
    modules.iter().zip(1..).map(|(m, id)| Param { id, module: (*m).to_owned(), stepped: true, hidden: hidden.contains(&id), ..Param::default() }).collect()
}

const MODULES: [&str; 6] = ["Stops/Great", "Stops/Grand-Orgue", "Stops/Swell", "", "Main", "Stops/Solo/"];

fn page(title: &str, elements: &str) -> String {
    format!(r#"{{"id":"p","title":"{title}","titleFromModule":true,"elements":[{elements}]}}"#)
}

fn parent(title: &str, from_module: bool, pages: &[String]) -> String {
    format!(r#"{{"id":"p","title":"{title}","titleFromModule":{from_module},"pages":[{}]}}"#, pages.join(","))
}

fn knob(id: u32) -> String {
    format!(r#"{{"element":"knob","parameter":{{"id":{id}}}}}"#)
}

fn file(pages: &[String]) -> String {
    format!(r#"{{"format":"oscairn.layout","version":2,"screen":{{"mode":"full","min":{{"width":1,"height":1}}}},"pages":[{}]}}"#, pages.join(","))
}

fn drawn(pages: &[String], ps: &[Param]) -> Layout {
    assert_eq!(check(file(pages).as_bytes(), "t.json", ps), Ok(()));
    read(file(pages).as_bytes(), "t.json", ps).unwrap()
}

fn title(elements: &str, hidden: &[u32]) -> String {
    drawn(&[page("Given", elements)], &params(MODULES, hidden)).pages[0].title.clone()
}

#[test]
fn the_title_is_the_last_part_of_the_first_shown_parameters_module() {
    let both = format!("{},{}", knob(1), knob(2));
    assert_eq!(title(&both, &[]), "Great");
    assert_eq!(title(&both, &[1]), "Grand-Orgue", "a hidden parameter names nothing");
    assert_eq!(title(&knob(5), &[]), "Main", "a path of one part");
    assert_eq!(title(&knob(6), &[]), "Solo", "a slash at the end is no part");
}

#[test]
fn the_given_title_stays_without_a_module_a_parameter_or_the_field() {
    assert_eq!(title(&format!("{},{}", knob(4), knob(1)), &[]), "Given", "the first parameter has no module");
    assert_eq!(title(r#"{"element":"label","text":"Great"}"#, &[]), "Given");
    // What the host draws for itself is no parameter, though it is numbered as one.
    let own = r#"{"element":"item-picker","id":"m","type":"org.test.item"},{"element":"keyboard","place":{"x":0,"y":0,"w":1,"h":1}},{"element":"selection","id":"s","count":2}"#;
    assert_eq!(title(own, &[]), "Given");
    assert_eq!(title(&format!("{own},{}", knob(3)), &[]), "Swell");
    for off in [page("Given", &knob(1)).replace("true", "false"), page("Given", &knob(1)).replace(r#""titleFromModule":true,"#, "")] {
        assert_eq!(drawn(&[off], &params(MODULES, &[])).pages[0].title, "Given");
    }
}

#[test]
fn a_widgets_parameters_count_in_their_place() {
    let widget = r#"{"element":"widget","source":"widgets/w.slint","component":"W","api":1,"parameters":[{"id":1},{"id":2}],"fallback":{"element":"label","text":"W"},"place":{"x":0,"y":0,"w":1,"h":1}}"#;
    assert_eq!(title(widget, &[]), "Great");
    assert_eq!(title(&format!("{widget},{}", knob(3)), &[1]), "Grand-Orgue");
    assert_eq!(title(&format!("{},{widget}", knob(3)), &[]), "Swell");
}

#[test]
fn nested_pages_and_their_parents_take_theirs() {
    let third = parent("Group", true, &[page("C", &knob(2)), page("D", &knob(3))]);
    let pages = [parent("Stops", false, &[page("A", &knob(1)), third]), parent("Parent", true, &[page("E", &knob(4)), page("F", &knob(5))])];
    let l = drawn(&pages, &params(MODULES, &[]));
    assert_eq!((l.pages[0].title.as_str(), l.pages[0].tabs.join(" ")), ("Stops", "Great Grand-Orgue Swell".into()));
    assert_eq!(l.pages[0].groups, [("Great".into(), 0..1), ("Grand-Orgue".into(), 1..3)]);
    assert_eq!((l.pages[1].title.as_str(), l.pages[1].tabs.join(" ")), ("Parent", "E Main".into()), "its first parameter has no module");
    // A tab that goes names nothing, and the ones after it keep their own.
    let l = drawn(&pages, &params(MODULES, &[2, 4]));
    assert_eq!(l.pages[0].groups, [("Great".into(), 0..1), ("Swell".into(), 1..2)]);
    assert_eq!((l.pages[1].title.as_str(), l.pages[1].tabs.join(" ")), ("Main", "Main".into()));
}

#[test]
fn it_is_true_or_false() {
    for bad in ["1", "null", r#""true""#] {
        let text = file(&[parent("P", false, &[page("A", &knob(1)).replace("true", bad)])]);
        assert_eq!(check(text.as_bytes(), "t.json", &params(MODULES, &[])), Err("t.json/pages/0/pages/0/titleFromModule is not true or false".into()));
    }
}
