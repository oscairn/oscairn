// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layout format's validation (RFC 0048, docs/layout-file.md) with an FM-like plugin's parameters: a valid layout
//! passes, and each kind of error is refused with its message. Ported from core/control/tests/layout_check.cpp
//! (control-layout-check); its layout folder and widget path cases are core/layout/rust/tests/folders.rs.
#![allow(clippy::unwrap_used)]

use oscairn_layout::json::{parse, Value};
use oscairn_layout::{check, check_with_pickers, Param};
use std::collections::HashSet;

fn param(id: u32, module: &str, field: &str, index: u64) -> Param {
    Param { id, module: module.into(), field: field.into(), index, ..Param::default() }
}

/// "Algorithm", each operator's Level, Ratio and Attack on "OP1".."OP8", and a plain "Output" on "Master".
fn fm() -> Vec<Param> {
    let mut ps = vec![param(1, "Algorithm", "algorithm", 0)];
    for op in 1..=8 {
        for field in ["operatorLevel", "ratio", "attack"] {
            ps.push(param(ps.len() as u32 + 1, &format!("OP{op}"), field, op));
        }
    }
    ps.push(param(ps.len() as u32 + 1, "Master", "", 0));
    ps
}

/// The PART page's parameters, every one a whole number, zone 1's fields the ranges'.
fn part_page() -> Vec<Param> {
    (1..100)
        .map(|id| match id {
            8 => param(id, "Part", "keyLow", 1),
            9 => param(id, "Part", "keyHigh", 1),
            10 => param(id, "Part", "velocityLow", 1),
            11 => param(id, "Part", "velocityHigh", 1),
            _ => param(id, "Part", "", 0),
        })
        // Zone n's range (ui/src/part/page.rs ZONE): its keys, its velocities and whether it shows.
        .chain((1..=8).flat_map(|n: u32| {
            ["keyLow", "keyHigh", "velocityLow", "velocityHigh", ""].into_iter().zip(100 + 10 * n..).map(move |(field, id)| param(id, "Part", field, if field.is_empty() { 0 } else { u64::from(n) + 1 }))
        }))
        .map(|p| Param { name: format!("P{}", p.id), stepped: true, ..p })
        .collect()
}

fn stepped(id: u32, module: &str) -> Param {
    Param { stepped: true, ..param(id, module, "", 0) }
}

const V1: &str = r#"{"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"#;
const V2: &str = r#"{"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},"#;
/// A table's column over the operators.
const LEVELS: &str = r#""columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]"#;

fn layout(elements: &str) -> String {
    format!(
        r#"{{"format":"oscairn.layout","version":1,"screen":{{"mode":"full","min":{{"width":960,"height":560}}}},"pages":[{{"id":"patch","title":"Patch","elements":[{elements}]}}]}}"#
    )
}

fn reference(module: &str, field: &str, index: u32) -> String {
    format!(r#"{{"module":"{module}","field":"{field}","index":{index}}}"#)
}

fn knob(module: &str, field: &str, index: u32) -> String {
    format!(r#"{{"element":"knob","label":"K","parameter":{}}}"#, reference(module, field, index))
}

#[track_caller]
fn passes(text: &str, ps: &[Param]) {
    assert_eq!(check(text.as_bytes(), "ok.json", ps), Ok(()), "{text:.400}");
}

/// Refused naming the file, and with `why` in the message.
#[track_caller]
fn refused(text: &str, ps: &[Param], why: &str) {
    let e = check(text.as_bytes(), "bad.json", ps).unwrap_err();
    assert!(e.starts_with("bad.json") && e.contains(why), "refused for {why:?}, got: {e}");
}

#[test]
fn a_layout_with_every_kind_of_element_passes() {
    let text = concat!(
        r#"{"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":960,"height":560},"grid":{"columns":12,"rows":8}},"#,
        r##""logo":"ui/fm.png","palette":{"accent":"#d2e026"},"##,
        r#""pages":[{"id":"patch","title":"Patch","elements":["#,
        r#"{"element":"view","label":"Algorithm","name":"fm"},"#,
        r#"{"element":"knob","label":"Output","parameter":{"module":"Master","field":"","index":0},"#,
        r#""visible":{"parameter":{"module":"Master","field":"","index":0},"value":1}},"#,
        r#"{"element":"label","label":"Output is sent to the main port","text":"Output is sent to the main port"},"#,
        r#"{"element":"image","label":"logo","source":"ui/fm.png"}"#,
        r#"]},{"id":"operators","title":"Operators","elements":["#,
        r#"{"element":"table","id":"ops","label":"Operators","rows":8,"place":{"x":0,"y":0,"w":6,"h":8},"#,
        r#""columns":[{"label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},"#,
        r#"{"label":"Ratio","parameter":{"module":"OP{i}","field":"ratio","index":"{i}"}}]},"#,
        r#"{"element":"detail","id":"op-detail","label":"Selected operator","from":"ops","place":{"x":6,"y":0,"w":6,"h":8},"#,
        r#""visible":{"table":"ops","rows":[1,2,3,4,5,6]},"elements":["#,
        r#"{"element":"slider","label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},"#,
        r#"{"element":"drawbar","label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},"#,
        r#"{"element":"switch","label":"Attack","parameter":{"module":"OP{i}","field":"attack","index":"{i}"}}]}"#,
        r#"]}]}"#
    );
    passes(text, &fm());
}

#[test]
fn steppers_ranges_and_buttons_need_parameters_of_their_kind() {
    let mut ps = fm();
    ps.push(Param { name: "Transpose".into(), ..stepped(200, "Part") });
    for (id, field) in [(201, "keyLow"), (202, "keyHigh"), (203, "velocityLow"), (204, "velocityHigh")] {
        ps.push(param(id, "Part", field, 1));
    }
    let (transpose, master) = (reference("Part", "", 0), reference("Master", "", 0));
    let [low, high, soft, hard] = ["keyLow", "keyHigh", "velocityLow", "velocityHigh"].map(|f| reference("Part", f, 1));
    for good in [
        format!(r#"{{"element":"stepper","label":"Transpose","parameter":{transpose}}}"#),
        format!(r#"{{"element":"range","label":"Keys","parameter":{low},"high":{high}}}"#),
        format!(r#"{{"element":"range","label":"Velocity","parameter":{soft},"high":{hard}}}"#),
        format!(r#"{{"element":"button","label":"","icon":"power","parameter":{transpose}}}"#),
    ] {
        passes(&layout(&good), &ps);
    }
    for (bad, why) in [
        (r#"{"element":"stepper","label":"T"}"#.to_owned(), "parameter reference is not an object"),
        (format!(r#"{{"element":"stepper","label":"T","parameter":{master}}}"#), "a stepper needs a whole-number parameter"),
        (format!(r#"{{"element":"range","label":"Keys","parameter":{low}}}"#), "needs a \"high\""),
        (format!(r#"{{"element":"range","parameter":{low},"high":{soft}}}"#), "a range's low and high ends are of different kinds"),
        (format!(r#"{{"element":"range","parameter":{low},"high":{low}}}"#), "a range's ends are the same parameter"),
        (format!(r#"{{"element":"range","parameter":{low},"high":{high},"low":{low}}}"#), "is a field the format does not define for a range"),
        (format!(r#"{{"element":"button","parameter":{master}}}"#), "a button needs a whole-number parameter"),
        (format!(r#"{{"element":"button","icon":"star","parameter":{transpose}}}"#), "names an icon the host does not draw: \"star\""),
        (format!(r#"{{"element":"switch","icon":"power","parameter":{transpose}}}"#), "is a field the format does not define for a switch"),
    ] {
        refused(&layout(&bad), &ps, why);
    }
}

/// The host's own layout file of the PART page (#531). Its ids are checked against the page's real parameters by the
/// UI's own test; here every id it may name is a whole-number parameter, zone 1's fields the ranges'.
#[test]
fn the_part_page_s_layout_file_passes() {
    let text = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../ui/layouts/part.json")).unwrap();
    assert_eq!(check(&text, "part.json", &part_page()), Ok(()));
}

#[test]
fn each_kind_of_error_is_refused_by_name() {
    let ps = fm();
    for (text, why) in [
        (r#"{"format":"oscairn.layout","version":3,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[]}"#.to_owned(), "is not oscairn.layout version 1 or 2"),
        (layout(r#"{"element":"dial","parameter":"{\"module\":\"Algorithm\",\"index\":0}"}"#), "does not know: \"dial\""),
        (r#"{"format":"oscairn.layout","version":1,"screen":{"mode":"wide","min":{"width":1,"height":1}},"pages":[]}"#.to_owned(), "does not define: \"wide\""),
        (layout(&knob("OP1", "banana", 1)), "is not an oscairn.ui field"),
        // A module no parameter is in, and an index its module does not have.
        (layout(&knob("OP9", "operatorLevel", 1)), "resolves to no parameter"),
        (layout(&knob("OP1", "operatorLevel", 2)), "resolves to no parameter"),
        (layout(r#"{"element":"view","name":"keyMap"}"#), "does not use: \"keyMap\""),
        (layout(r#"{"element":"detail","from":"none","elements":[{"element":"label","label":"x"}]}"#), "points to no table on the page"),
        (layout(r#"{"element":"knob","label":"X"}"#), "parameter reference is not an object"),
        (layout(r#"{"element":"drawbar","label":"16'"}"#), "parameter reference is not an object"),
        (format!(r#"{V1}"pages":[{{"id":"ops","title":"Ops","elements":[{{"element":"table","id":"t","rows":8}}]}}]}}"#), "needs a \"columns\""),
        (format!(r#"{V1}"pages":[{{"elements":[{{"element":"table","id":"t","rows":2.5,{LEVELS}}}]}}]}}"#), "is not a whole number"),
        // A field the format does not define: at the root, in an element, in a reference and in a page.
        (format!(r#"{V1}"colour":"red","pages":[]}}"#), "/colour is a field the format does not define"),
        (layout(r#"{"element":"label","txt":"x"}"#), "/pages/0/elements/0/txt is a field the format does not define for a label"),
        (layout(r#"{"element":"knob","parameter":{"module":"Master","field":"","index":0,"extra":1}}"#), "/extra is a field the format does not define"),
        (format!(r#"{V1}"pages":[{{"elements":[{{"element":"label"}}],"visible":{{"table":"t","rows":[1]}}}}]}}"#), "/pages/0/visible is a field the format does not define"),
        (layout(r#"{"element":"label","place":{"x":10,"y":0,"w":4,"h":1}}"#), "does not fit the screen's grid (12 by 8 cells)"),
        (layout(r#"{"element":"label","place":{"x":0,"y":0,"w":0,"h":1}}"#), "needs x and y of zero or more"),
        (layout(r#"{"element":"label","visible":{"table":"none","rows":[1]}}"#), "points to no table on the page"),
        (
            format!(r#"{V1}"pages":[{{"elements":[{{"element":"table","id":"t","rows":2,{LEVELS}}},{{"element":"label","visible":{{"table":"t","rows":[3]}}}}]}}]}}"#),
            "is not a row of table \"t\" (1 to 2)",
        ),
        // A table inside a detail still needs its rows: a missing "rows" is not a table of none.
        (
            format!(r#"{V1}"pages":[{{"elements":[{{"element":"table","id":"t","rows":2,{LEVELS}}},{{"element":"detail","from":"t","elements":[{{"element":"table","id":"n",{LEVELS}}}]}}]}}]}}"#),
            "needs a \"rows\"",
        ),
        ("not json".to_owned(), "not valid JSON"),
    ] {
        refused(&text, &ps, why);
    }
}

#[test]
fn a_reference_names_one_parameter() {
    let mut ps = fm();
    ps.extend([(90, "Left"), (91, "Right")].map(|(id, name)| Param { name: name.into(), ..param(id, "Pair", "", 0) }));
    let ambiguous = layout(&knob("Pair", "", 0));
    for why in ["matches 2 parameters", "\"Left\" (id 90)", "\"Right\" (id 91)"] {
        refused(&ambiguous, &ps, why);
    }
    passes(&layout(r#"{"element":"knob","label":"K","parameter":{"id":91}}"#), &ps);
    refused(&layout(r#"{"element":"knob","label":"K","parameter":{"id":5000}}"#), &ps, "resolves to no parameter with id 5000");
    refused(&layout(r#"{"element":"knob","label":"K","parameter":{"id":91,"module":"Pair"}}"#), &ps, "/module is a field the format does not define");

    // Every row of a table resolves: one operator missing refuses it.
    let table = format!(r#"{V1}"pages":[{{"id":"ops","title":"Ops","elements":[{{"element":"table","id":"t","label":"T","rows":8,{LEVELS}}}]}}]}}"#);
    passes(&table, &ps);
    ps.retain(|p| p.module != "OP5");
    refused(&table, &ps, "resolves to no parameter");
}

/// Format version 2's tabs block and nested pages (RFC 0051 step 3, #623).
#[test]
fn nested_pages_and_tabs_keep_their_limits() {
    let ps = fm();
    let k = knob("Master", "", 0);
    let leaf = |id: &str| format!(r#"{{"id":"{id}","title":"{id}","elements":[{k}]}}"#);
    let file = |tabs: &str, pages: &str| if tabs.is_empty() { format!(r#"{V2}"pages":{pages}}}"#) } else { format!(r#"{V2}"tabs":{tabs},"pages":{pages}}}"#) };
    let one = format!("[{}]", leaf("a"));
    let three = format!(
        r#"[{},{{"id":"b","title":"b","pages":[{},{{"id":"b2","title":"b2","pages":[{},{}]}}]}}]"#,
        leaf("a"),
        leaf("b1"),
        leaf("x"),
        leaf("y")
    );
    passes(&file(r#"{"levels":[{"placement":"left"},{"placement":"bottom"},{"placement":"host"}]}"#, &three), &ps);
    passes(&file(r#"{"levels":[{}]}"#, &three), &ps);
    passes(&file("{}", &one), &ps);
    passes(&format!(r#"{V1}"pages":{one}}}"#), &ps);
    let pages = |n: usize| format!("[{}]", vec![leaf("p"); n].join(","));
    passes(&file("", &pages(16)), &ps);
    for (text, why) in [
        (file(r#"{"levels":[{"placement":"middle"}]}"#, &three), "/tabs/levels/0/placement is not top, bottom, left, right or host: \"middle\""),
        (file(r#"{"levels":[{"placement":"top"},{"placement":"top"}]}"#, &one), "/tabs/levels has 2 levels; the pages have 1"),
        (file(r#"{"levels":[{},{},{},{}]}"#, &three), "/tabs/levels has more than three levels"),
        (file(r#"{"levels":[{"look":"round"}]}"#, &three), "/tabs/levels/0/look is a field the format does not define"),
        (file(r#"{"style":"x"}"#, &three), "/tabs/style is a field the format does not define"),
        (file("", &format!(r#"[{{"id":"a","elements":[{k}],"pages":[{}]}}]"#, leaf("b"))), "/pages/0 has both \"elements\" and \"pages\""),
        (
            file("", &format!(r#"[{{"id":"a","pages":[{{"id":"b","pages":[{{"id":"c","pages":[{}]}}]}}]}}]"#, leaf("d"))),
            "/pages/0/pages/0/pages/0/pages is a fourth level of pages (three at most)",
        ),
        (file("", &format!(r#"[{{"id":"a","pages":{}}}]"#, pages(17))), "/pages/0/pages has more than 16 pages"),
        (file("", &pages(17)), "/pages has more than 16 pages"),
        (file("", r#"[{"id":"a","pages":[]}]"#), "/pages/0/pages needs at least one page"),
        (
            file("", &format!(r#"[{{"id":"a","pages":[{{"id":"b","elements":[{}]}}]}}]"#, knob("OP9", "operatorLevel", 1))),
            "/pages/0/pages/0/elements/0/parameter resolves to no parameter",
        ),
        (format!(r#"{V1}"tabs":{{}},"pages":{one}}}"#), "/tabs needs format version 2"),
        (format!(r#"{V1}"pages":[{{"id":"a","pages":{one}}}]}}"#), "/pages/0/pages needs format version 2"),
    ] {
        refused(&text, &ps, why);
    }
}

/// A selection shared by a widget, a detail and a rule, and a widget's 128 parameters (RFC 0051, #716). A widget's
/// `knobs` mapping has every case of the C++ test in core/layout/rust/tests/knobs.rs.
#[test]
fn selections_and_widgets_keep_their_limits() {
    let ps = fm();
    let master = reference("Master", "", 0);
    let page = |elements: &str| format!(r#"{V2}"pages":[{{"id":"s","elements":[{elements}]}}]}}"#);
    let selection = r#"{"element":"selection","id":"op","count":2,"label":"Operator"}"#;
    let widget = |fields: &str| {
        format!(
            r#"{{"element":"widget","source":"widgets/w.slint","component":"W","api":1,"place":{{"x":0,"y":0,"w":1,"h":1}},"fallback":{{"element":"knob","parameter":{master}}}{fields}}}"#
        )
    };
    let detail = r#"{"element":"detail","from":"op","elements":[{"element":"knob","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]}"#;
    let rule = format!(r#"{{"element":"knob","parameter":{master},"visible":{{"table":"op","rows":[2]}}}}"#);
    passes(&page(&[selection, &widget(r#","selection":"op""#), detail, &rule].join(",")), &ps);
    let bound = |n: usize| page(&widget(&format!(r#","parameters":[{}]"#, vec![master.as_str(); n].join(","))));
    passes(&bound(128), &ps);
    for (text, why) in [
        (page(&format!("{},{selection}", widget(r#","selection":"ops""#))), "/selection points to no selection or table on the page: \"ops\""),
        (page(r#"{"element":"selection","id":"op","count":65}"#), "\"count\" is not a whole number from 1 to 64"),
        (page(r#"{"element":"selection","id":"op"}"#), "needs a \"count\""),
        (page(&format!(r#"{selection},{{"element":"detail","from":"op","elements":[{{"element":"selection","id":"in","count":2}}]}}"#)), "is a selection inside a detail"),
        (page(&format!("{selection},{selection}")), "uses id \"op\" twice"),
        (format!(r#"{V1}"pages":[{{"id":"s","elements":[{selection}]}}]}}"#), "is a selection, which needs format version 2"),
        (bound(129), "/parameters binds more than 128 parameters"),
    ] {
        refused(&text, &ps, why);
    }
}

/// The host's item picker (RFC 0052): ids, types and mode filters, an id unique across all of a plugin's files.
#[test]
fn item_pickers_are_checked_and_their_ids_unique() {
    let mut ps = fm();
    ps.push(stepped(300, "Mode"));
    let picker = |fields: &str| format!(r#"{{"element":"item-picker",{fields}}}"#);
    let one = picker(r#""id":"reverb","type":"org.oscairn.effects.reverb-model","label":"Model","none":"None","maxVersion":1"#);
    let two = picker(r#""id":"reverb-2","type":"org.oscairn.effects.reverb-model","maxVersion":0,"filter":{"field":"mode","param":300}"#);
    passes(&layout(&format!("{one},{two}")), &ps);
    for (fields, why) in [
        (r#""type":"org.example.model""#, "needs a \"id\""),
        (r#""id":"","type":"org.example.model""#, "1 to 32 bytes"),
        (r#""id":"Reverb","type":"org.example.model""#, "1 to 32 bytes"),
        (r#""id":"reverb""#, "needs a \"type\""),
        (r#""id":"reverb","type":"oscairn.performance""#, "item type's ID"),
        (r#""id":"reverb","type":"org..model""#, "item type's ID"),
        (r#""id":"reverb","type":"org.example.model","none":"""#, "1 to 32 bytes"),
        (r#""id":"reverb","type":"org.example.model","maxVersion":-1"#, "0 to 4294967295"),
        (r#""id":"reverb","type":"org.example.model","maxVersion":1.5"#, "whole number"),
        (r#""id":"reverb","type":"org.example.model","maxVersion":4294967296"#, "0 to 4294967295"),
        (r#""id":"reverb","type":"org.example.model","filter":{"field":"Mode","param":300}"#, "1 to 32 bytes"),
        (r#""id":"reverb","type":"org.example.model","filter":{"field":"mode","param":1}"#, "not stepped"),
        (r#""id":"reverb","type":"org.example.model","filter":{"field":"mode","param":999}"#, "resolves to no parameter"),
        (r#""id":"reverb","type":"org.example.model","filter":{"field":"mode","param":0}"#, "resolves to no parameter with id 0"),
        (r#""id":"reverb","type":"org.example.model","filter":{"field":"mode","param":4294967296}"#, "is not a parameter id"),
        (r#""id":"reverb","type":"org.example.model","parameter":{"id":1}"#, "field the format does not define"),
        (r#""id":"reverb","type":"org.example.model","fallback":{"element":"label"}"#, "field the format does not define"),
    ] {
        refused(&layout(&picker(fields)), &ps, why);
    }
    assert!(check(layout(&format!("{one},{one}")).as_bytes(), "twice.json", &ps).is_err(), "an id used twice in a file");
    let mut ids = HashSet::new();
    assert_eq!(check_with_pickers(layout(&one).as_bytes(), "one.json", &ps, &mut ids), Ok(()));
    assert!(check_with_pickers(layout(&one).as_bytes(), "two.json", &ps, &mut ids).is_err(), "the same id in another layout file");
    let mut untouched = HashSet::new();
    let bad = layout(&picker(r#""id":"bad","type":"oscairn.performance""#));
    assert!(check_with_pickers(bad.as_bytes(), "bad.json", &ps, &mut untouched).is_err());
    assert!(untouched.is_empty(), "a refused file commits no picker ids");
}

/// The check's own words for each layout of fixtures/layout-cases.jsonl, whose verdicts layout_docs.py holds the schema to.
#[test]
fn the_schemas_cases_are_answered_as_they_say() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/layout-cases.jsonl")).unwrap();
    let mut cases = 0;
    for line in text.lines() {
        let case = parse(line.as_bytes()).unwrap();
        let text = |k: &str| match case.member(k) {
            Some(Value::String(s)) => Some(s.as_str()),
            _ => None,
        };
        let ps = if text("params") == Some("part10") { part_page() } else { fm() };
        let answer = check(text("layout").unwrap().as_bytes(), "layout.json", &ps).err().unwrap_or_default();
        assert_eq!(answer, text("refused").unwrap(), "{line:.400}");
        cases += 1;
    }
    assert!(cases > 60, "only {cases} cases");
}
