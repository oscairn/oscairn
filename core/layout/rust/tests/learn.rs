// SPDX-License-Identifier: AGPL-3.0-or-later
//! A key range's `learn` and the `keyboard` element (#531): what the check refuses and what the UI reads.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oscairn_layout::{check, read, Param};

fn params() -> Vec<Param> {
    ["keyLow", "keyHigh", "velocityLow", "velocityHigh"].iter().zip(1..).map(|(f, id)| Param { id, field: (*f).into(), stepped: true, ..Param::default() }).collect()
}

fn file(elements: &str) -> String {
    format!(r#"{{"format":"oscairn.layout","version":2,"screen":{{"mode":"full","min":{{"width":1,"height":1}}}},"pages":[{{"id":"p","elements":[{elements}]}}]}}"#)
}

fn range(low: u32, extra: &str) -> String {
    file(&format!(r#"{{"element":"range","parameter":{{"id":{low}}},"high":{{"id":{}}}{extra}}}"#, low + 1))
}

const PLACE: &str = r#","place":{"x":0,"y":0,"w":4,"h":1}"#;

#[test]
fn learn_is_for_a_placed_range_of_keys() {
    let learns = |text: &str| read(text.as_bytes(), "l", &params()).map(|l| l.pages[0].items[0].learn);
    assert_eq!(learns(&range(1, &format!(r#"{PLACE},"learn":true"#))), Ok(true));
    assert_eq!(learns(&range(1, r#","learn":false"#)), Ok(false));
    assert_eq!(learns(&range(1, "")), Ok(false));
    for (text, why) in [
        (range(1, r#","learn":true"#), "\"learn\" needs a \"place\""),
        (range(3, &format!(r#"{PLACE},"learn":true"#)), "\"learn\" needs a range of keys"),
        (range(1, &format!(r#"{PLACE},"learn":1"#)), "is not true or false"),
        (file(r#"{"element":"keyboard","parameter":{"id":1}}"#), "is a field the format does not define for a keyboard"),
        (file(r#"{"element":"keyboard"}"#), "needs a \"place\""),
    ] {
        let said = check(text.as_bytes(), "l", &params()).unwrap_err();
        assert!(said.contains(why), "{said}");
    }
}

#[test]
fn a_keyboards_stop_comes_after_the_selections_and_the_pickers() {
    let text = file(r#"{"element":"keyboard","place":{"x":0,"y":0,"w":4,"h":1}},{"element":"selection","id":"s","count":2},{"element":"item-picker","id":"m","type":"org.example.model"},{"element":"keyboard","place":{"x":0,"y":1,"w":4,"h":1}}"#);
    let l = read(text.as_bytes(), "l", &params()).unwrap();
    assert_eq!(l.keyboards, 2);
    assert_eq!(l.pages[0].items.iter().map(|i| (i.widget, i.param)).filter(|i| i.0 == "keyboard").collect::<Vec<_>>(), [("keyboard", 6), ("keyboard", 7)]);
}
