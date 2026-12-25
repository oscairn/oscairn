// SPDX-License-Identifier: AGPL-3.0-or-later
//! Importing a block into a chain (#17): the Library as where to choose it from, the blocks listed, the request each place
//! makes and what is said. The whole way on the shell, by panel moves, is in chain.rs's walk.

use super::chain::{chain_labels, marks_graph, message, open, rows};
use super::library::{library, tabs, Rig};
use super::*;
use crate::chain::{Outcome, Request, Screen as Chain};
use crate::client::Error;
use crate::library::Outcome as Chosen;

/// `performance.contents` with its blocks: one named, one without a name.
pub(super) fn contents() -> serde_json::Value {
    json!({
        "parts": [{"id": 1, "name": "Lead", "bus": false, "blocks": [{"id": "node-1", "name": "Low", "plugin": "org.example.synth", "version": "1"}]},
                  {"id": 2, "name": "Bus A", "bus": true, "blocks": [{"id": "node-4", "name": "", "plugin": "org.oscairn.delay", "version": "2"}]}],
        "scenes": [{"id": 4, "name": "Quiet"}, {"id": 9, "name": "Loud"}], "scene": 4,
    })
}

fn sent(c: &mut Chain) -> Vec<(&'static str, serde_json::Value)> {
    std::mem::take(&mut c.out).into_iter().map(|o| (o.1, o.2)).filter(|o| o.0 != "window.info").collect()
}

fn press(c: &mut Chain, ui: &Shell, label: &str) -> Outcome {
    let at = chain_labels(ui).iter().position(|l| l == label).unwrap_or_else(|| panic!("no {label} in {:?}", chain_labels(ui)));
    c.tap(at as i32)
}

/// The insert row `at` pressed, then "Import block...", and /p/x chosen.
fn choosing(c: &mut Chain, ui: &Shell, at: i32) {
    c.tap(at);
    assert_eq!(press(c, ui, "Import block..."), Outcome::Source);
    c.source("Brass Corner", "/p/x");
    assert_eq!(sent(c), [("performance.contents", json!({"directory": "/p/x", "blocks": true}))]);
}

#[test]
fn a_block_goes_where_it_was_asked_for() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &marks_graph());
    choosing(&mut c, ui, 2);
    assert_eq!(chain_labels(ui), ["Reading its blocks..."]);
    assert!(rows(ui)[0].busy, "a calm wait");
    // The answer of one chosen before is not this one's.
    c.reply(Request::Held("/p/before".into()), Ok(contents()));
    assert_eq!(chain_labels(ui), ["Reading its blocks..."]);
    c.reply(Request::Held("/p/x".into()), Ok(contents()));
    assert_eq!(rows(ui).iter().map(|r| (r.label.to_string(), r.value.to_string())).collect::<Vec<_>>(), [("Settings from scene", "As saved"), ("Low", "Lead"), ("org.oscairn.delay", "Bus A")].map(|(a, b)| (a.to_string(), b.to_string())));
    // The scene stops at both ends.
    for (by, name) in [(-1, "As saved"), (1, "Quiet"), (5, "Loud"), (-9, "As saved")] {
        c.step_row(0, by);
        assert_eq!(rows(ui)[0].value.as_str(), name);
    }
    press(&mut c, ui, "Low");
    assert_eq!(sent(&mut c), [("performance.importBlock", json!({"directory": "/p/x", "block": "node-1", "part": 10, "index": 1}))], "one request, which commits itself");
    assert_eq!(message(ui), "Importing “Low”...");
    let r = json!({"node": 8, "notes": ["the wire from Old to Aside was removed"], "missingItems": [{"type": "t", "id": "i", "sha256": ""}]});
    assert!(c.reply(Request::Import("Low".into()), Ok(r)), "the graph is read again");
    assert_eq!(message(ui), "Imported “Low”; the wire from Old to Aside was removed; 1 of the library items it uses not installed");
    // Into a lane.
    let mut g = marks_graph();
    g["parts"][0]["chain"] = json!([{"split": 5}]);
    g["parts"][0]["splits"] = json!([{"id": 5, "kind": "copy", "lanes": [{"chain": [2]}, {"chain": [1]}]}]);
    c.graph(&g);
    press(&mut c, ui, "1. Split");
    press(&mut c, ui, "Lane 2");
    choosing(&mut c, ui, 2);
    c.reply(Request::Held("/p/x".into()), Ok(contents()));
    press(&mut c, ui, "org.oscairn.delay");
    assert_eq!(sent(&mut c), [("performance.importBlock", json!({"directory": "/p/x", "block": "node-4", "part": 10, "index": 1, "split": 5, "lane": 1}))]);
    assert!(c.reply(Request::Import("x".into()), Err(Error { code: -32602, message: "version 1 is not installed".into(), data: Default::default() })));
    assert_eq!(message(ui), "The engine refused: version 1 is not installed");
}

// A refusal to read it, nothing in it, and an answer of another shape are said, and Back goes to the chain.
#[test]
fn what_cannot_be_listed_is_said() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut c = open(&s, &marks_graph());
    let refused = Err(Error { code: -32005, message: "unsupported format version".into(), data: Default::default() });
    for (answer, says) in [(refused, "The engine refused: unsupported format version"), (Ok(json!({"parts": [], "scenes": []})), "No blocks in it"), (Ok(json!({"parts": [3, {"blocks": 4}], "scenes": "x"})), "No blocks in it")] {
        choosing(&mut c, ui, 0);
        c.reply(Request::Held("/p/x".into()), answer);
        assert_eq!(chain_labels(ui), [says]);
        c.tap(0);
        assert!(sent(&mut c).is_empty());
        assert_eq!(c.back(), Outcome::Stay);
        assert_eq!(chain_labels(ui)[0], "+ Insert plugin here");
    }
}

// The Library to choose from: its tabs, search and list as they are, no actions, a press only names the item; closed, it is
// the Library again.
#[test]
fn the_library_names_what_is_chosen_and_does_nothing_else() {
    let mut r = Rig::new(library());
    r.c.source();
    r.c.open();
    r.settle();
    assert_eq!(r.c.path(), ["Library", "Import a block from"]);
    assert_eq!(tabs(r.ui()), ["Performances", "Sounds"]);
    assert!(r.c.bar_tools().is_empty());
    r.e.calls.clear();
    let at = chain_labels(r.ui()).iter().position(|l| l == "Brass Corner").unwrap();
    assert_eq!(r.c.tap(at as i32), Chosen::Source("Brass Corner".into(), "/library/performances/p4".into()));
    assert_eq!(r.c.tool(0), Chosen::Stay);
    r.c.tap_page(1);
    r.settle();
    assert_eq!(r.e.methods(), ["library.query"], "nothing opened, auditioned or installed");
    let sound = chain_labels(r.ui())[0].clone();
    assert!(matches!(r.c.tap(0), Chosen::Source(name, path) if name == sound && path.starts_with("/library/sounds/")));
    r.c.hidden();
    assert!(!r.c.sourcing());
}
