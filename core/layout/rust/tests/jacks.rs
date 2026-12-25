// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `patch-jack` and `led` elements (#906): what the check refuses and what the UI reads.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oscairn_layout::{check, read, Jack, Param};

fn params() -> Vec<Param> {
    (1..=3).map(|id| Param { id, module: format!("Jack {id}"), stepped: id < 3, ..Param::default() }).collect()
}

fn file(elements: &str) -> String {
    format!(r#"{{"format":"oscairn.layout","version":1,"screen":{{"mode":"full","min":{{"width":1,"height":1}},"grid":{{"columns":16,"rows":8}}}},"pages":[{{"id":"p","elements":[{elements}]}}]}}"#)
}

fn jack(extra: &str) -> String {
    file(&format!(r#"{{"element":"patch-jack","label":"Cutoff 1 In","parameter":{{"id":1}},"place":{{"x":0,"y":0,"w":4,"h":1}}{extra}}}"#))
}

const LED: &str = r#""element":"led","label":"LFO","feed":"lfo","place":{"x":4,"y":0,"w":2,"h":1}"#;

fn led(extra: &str) -> String {
    file(&format!("{{{LED}{extra}}}"))
}

#[test]
fn a_patch_jack_is_a_stepped_parameter_with_its_groups() {
    let text = jack(r#","dead":1,"groups":[{"label":"LFO","first":2},{"label":"Envelopes","first":4}]"#);
    let l = read(text.as_bytes(), "l", &params()).unwrap();
    let item = &l.pages[0].items[0];
    assert_eq!((item.widget, item.param, item.label.as_deref(), item.place.map(|p| (p.w, p.h))), ("patch-jack", 0, Some("Cutoff 1 In"), Some((4, 1))));
    assert_eq!(l.jacks, [Jack { param: 0, groups: vec![("LFO".into(), 2), ("Envelopes".into(), 4)], dead: Some(1) }]);
    assert_eq!(read(jack("").as_bytes(), "l", &params()).unwrap().jacks, [Jack { param: 0, groups: vec![], dead: None }], "groups and dead are optional");
    // A detail's jacks, one for each row.
    let rows = file(r#"{"element":"table","id":"t","rows":2,"columns":[]},{"element":"detail","from":"t","elements":[{"element":"patch-jack","parameter":{"module":"Jack {i}","field":"","index":0}}]}"#);
    let l = read(rows.as_bytes(), "l", &params()).unwrap();
    assert_eq!(l.jacks.iter().map(|j| j.param).collect::<Vec<_>>(), [0, 1]);
    assert!(l.pages[0].items.iter().all(|i| i.widget == "patch-jack"));
}

#[test]
fn a_bad_patch_jack_is_refused() {
    for (text, why) in [
        (file(r#"{"element":"patch-jack"}"#), "parameter reference is not an object"),
        (file(r#"{"element":"patch-jack","parameter":{"id":3}}"#), "a patch-jack needs a whole-number parameter"),
        (jack(r#","icon":"edit""#), "is a field the format does not define for a patch-jack"),
        (jack(r#","groups":{}"#), "/groups is not an array of 1 to 64 groups"),
        (jack(r#","groups":[]"#), "/groups is not an array of 1 to 64 groups"),
        (jack(r#","groups":[1]"#), "/groups/0 is not an object"),
        (jack(r#","groups":[{"label":"LFO","first":1,"last":2}]"#), "/groups/0/last is a field the format does not define"),
        (jack(r#","groups":[{"first":1}]"#), "/groups/0"),
        (jack(r#","groups":[{"label":"","first":1}]"#), "/groups/0/label is empty"),
        (jack(r#","groups":[{"label":"LFO","first":1.5}]"#), "/groups/0"),
        (jack(r#","groups":[{"label":"A","first":4},{"label":"B","first":4}]"#), "/groups/1/first is not after the group before it"),
        (jack(r#","dead":1.5"#), "/dead"),
        (file(r#"{"element":"knob","parameter":{"id":1},"dead":1}"#), "is a field the format does not define for a knob"),
        (file(r#"{"element":"knob","parameter":{"id":1},"groups":[]}"#), "is a field the format does not define for a knob"),
    ] {
        let said = check(text.as_bytes(), "l", &params()).unwrap_err();
        assert!(said.contains(why), "{said}\n  not: {why}");
    }
}

#[test]
fn an_led_names_a_feed_and_follows_its_rule() {
    let text = led(r#","visible":{"parameter":{"id":2},"value":1}"#);
    let l = read(text.as_bytes(), "l", &params()).unwrap();
    assert!(l.pages[0].items.is_empty(), "nothing the cursor stops at");
    let lit = |v: f64| l.leds(0, None, &|_| v, &|_| 1).iter().map(|x| (x.label.clone(), x.feed.clone(), x.place.x)).collect::<Vec<_>>();
    assert_eq!(lit(1.), [("LFO".to_string(), "lfo".to_string(), 4)]);
    assert!(lit(0.).is_empty(), "hidden by its rule");
    assert!(l.watches(1) && !l.watches(0), "the page is laid out again when the rule's parameter moves");
}

#[test]
fn a_bad_led_is_refused() {
    for (text, why) in [
        (file(r#"{"element":"led","feed":"lfo"}"#), "\"place\""),
        (file(r#"{"element":"led","place":{"x":0,"y":0,"w":1,"h":1}}"#), "\"feed\""),
        (file(r#"{"element":"led","feed":"","place":{"x":0,"y":0,"w":1,"h":1}}"#), "/feed is empty"),
        (led(r#","parameter":{"id":1}"#), "is a field the format does not define for a led"),
        (file(&format!(r#"{{"element":"table","id":"t","rows":2,"columns":[]}},{{"element":"detail","from":"t","elements":[{{{LED}}}]}}"#)), "is an led inside a detail"),
    ] {
        let said = check(text.as_bytes(), "l", &params()).unwrap_err();
        assert!(said.contains(why), "{said}\n  not: {why}");
    }
}
