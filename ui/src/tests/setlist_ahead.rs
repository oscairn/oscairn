// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist's neighbors loaded ahead (issue #475): which the engine is asked for after a switch and in what order, that a
//! slot pressed meanwhile goes before them, and the warm icon, which shows what the engine says it holds.

use super::setlist_bar::*;
use super::setlist_manage::saved;
use super::*;
use crate::Theme;
use std::time::Duration;

const WAIT: Duration = Duration::from_millis(80);

fn fixture(name: &str) -> Fixture {
    on_setlist(name, 1, "grid", 1, 8)
}

/// The slot `row` of the view opened, and the engine's answer: its neighbors are what is asked next.
fn opened(f: &mut Fixture, row: i32) {
    state(f).invoke_tapped_slot(row);
    let load = f.engine.request();
    assert_eq!(load["method"], "library.load", "{load}");
    f.reply(&load, json!({"result": {}}));
}

fn folders(songs: &[usize]) -> serde_json::Value {
    json!(songs.iter().map(|i| format!("/lib/p{i}")).collect::<Vec<_>>())
}

/// The next request is a prepare of the Performances `songs`, answered with what is `held`.
fn prepares(f: &mut Fixture, songs: &[usize], held: &[bool]) {
    let r = f.engine.request();
    assert_eq!((r["method"].as_str(), &r["params"]), (Some("performance.prepare"), &json!({"directories": folders(songs)})));
    f.reply(&r, json!({"result": {"prepared": held.first() == Some(&true), "held": held}}));
}

fn asks_nothing(f: &mut Fixture, why: &str) {
    let r = f.engine.try_request(WAIT);
    assert!(r.is_none(), "{why}: {r:?}");
}

/// The numbers of the slots with the warm icon.
fn warm(f: &Fixture) -> Vec<i32> {
    slots(f).iter().filter(|s| s.warm).map(|s| s.number).collect()
}

/// The engine's workers' memory changed, and `memory.state` says what its prepared entries take: what `performance.warmth` is
/// asked about then, answered with `held`.
fn memory(f: &mut Fixture, workers: u64, state: serde_json::Value, held: &[bool]) -> Vec<serde_json::Value> {
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.1, "audioDevice": "null", "sampleRate": 48000, "workers": [{"memory": workers << 20}]}})));
    f.pump();
    std::thread::sleep(shell::METER_INTERVAL); // the shell asks no faster
    slint::platform::update_timers_and_animations();
    let mut asked = vec![];
    while let Some(r) = f.engine.try_request(WAIT) {
        let result = match r["method"].as_str() {
            Some("memory.state") => state.clone(),
            Some("performance.warmth") => {
                asked.push(r["params"]["directories"].clone());
                json!({"warm": held})
            }
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
    asked
}

// After a switch: the next, the previous, then outward, one more in each request (so a load waits behind one at most), three
// each way; each slot is marked as the engine says it is held.
#[test]
fn the_neighbors_are_prepared_nearest_first_and_marked_warm() {
    let mut f = fixture("ahead-order");
    assert_eq!(warm(&f), Vec::<i32>::new());
    opened(&mut f, 3);
    assert_eq!(warm(&f), [4], "the one playing");
    prepares(&mut f, &[4], &[true]);
    assert_eq!(warm(&f), [4, 5]);
    prepares(&mut f, &[4, 2], &[true, true]);
    assert_eq!(warm(&f), [3, 4, 5]);
    prepares(&mut f, &[4, 2, 5], &[true; 3]);
    prepares(&mut f, &[4, 2, 5, 1], &[true; 4]);
    prepares(&mut f, &[4, 2, 5, 1, 6], &[true; 5]);
    prepares(&mut f, &[4, 2, 5, 1, 6, 0], &[true; 6]);
    asks_nothing(&mut f, "three each way");
    assert_eq!(warm(&f), [1, 2, 3, 4, 5, 6, 7]);
    // On to the next: the marks of the ones before go at once, and its own neighbors are asked for.
    opened(&mut f, 4);
    assert_eq!(warm(&f), [5]);
    prepares(&mut f, &[5], &[true]);
}

// It stops at the first that does not fit; the next not fitting still tries the previous. What the engine let go to make room
// for another loses its mark.
#[test]
fn preparing_stops_where_the_memory_ends() {
    let mut f = fixture("ahead-full");
    opened(&mut f, 3);
    prepares(&mut f, &[4], &[false]);
    prepares(&mut f, &[4, 2], &[false, true]);
    assert_eq!(warm(&f), [3, 4]);
    prepares(&mut f, &[4, 2, 5], &[true, false, false]);
    assert_eq!(warm(&f), [4, 5], "the previous was given up");
    asks_nothing(&mut f, "no further one is asked for");
}

// One that cannot be read is passed over; a busy engine is left alone until the next switch.
#[test]
fn one_that_cannot_be_read_is_passed_over() {
    let mut f = fixture("ahead-unreadable");
    opened(&mut f, 3);
    let r = f.engine.request();
    assert_eq!(r["params"]["directories"], folders(&[4]));
    f.reply(&r, json!({"error": {"code": -32005, "message": "no such file"}}));
    prepares(&mut f, &[2], &[true]);
    let r = f.engine.request();
    assert_eq!(r["params"]["directories"], folders(&[2, 5]));
    f.reply(&r, json!({"error": {"code": -32009, "message": "busy"}}));
    asks_nothing(&mut f, "busy");
    assert_eq!(warm(&f), [3, 4]);
    assert_eq!(f.screen.ui.global::<Bar>().get_notice(), "", "nothing the musician asked for failed");
}

// A slot pressed while a neighbor is prepared opens next: no further neighbor goes before it, and the old ones are forgotten.
#[test]
fn a_slot_pressed_goes_before_the_neighbors() {
    let mut f = fixture("ahead-pressed");
    opened(&mut f, 3);
    let preparing = f.engine.request();
    state(&f).invoke_tapped_slot(6);
    let load = f.engine.request();
    assert_eq!((load["method"].as_str(), load["params"]["id"].as_str()), (Some("library.load"), Some("p6")));
    f.reply(&preparing, json!({"result": {"prepared": true, "held": [true]}}));
    asks_nothing(&mut f, "a slot is opening");
    f.reply(&load, json!({"result": {}}));
    prepares(&mut f, &[7], &[true]);
    prepares(&mut f, &[7, 5], &[true, true]);
}

// Empty slots, placeholders and Performances not in the library are passed over, a song twice in the setlist is asked once, and
// the one playing not at all.
#[test]
fn only_slots_that_open_are_prepared_each_once() {
    let mut d = doc("ahead-odd-1", "Night 1", "grid", 1, 8);
    d["pages"][0]["slots"][3] = json!(null);
    d["pages"][0]["slots"][4]["id"] = json!("");
    d["pages"][0]["slots"][5]["id"] = json!("gone");
    d["pages"][0]["slots"][1]["id"] = json!("p2");
    d["pages"][0]["slots"][7]["id"] = json!("p0");
    let mut f = on_setlist_doc("ahead-odd", 1, d);
    opened(&mut f, 2);
    prepares(&mut f, &[6], &[true]);
    prepares(&mut f, &[6, 0], &[true; 2]);
    asks_nothing(&mut f, "no other");
    assert_eq!(warm(&f), [1, 2, 3, 7, 8], "every slot holding one of them");
}

// The engine gives up what it holds when memory runs short, without a word: the UI asks once what it says of its memory
// changed, and the marks follow. A status that changes nothing there asks nothing.
#[test]
fn a_neighbor_given_up_loses_its_mark() {
    let mut f = fixture("ahead-pressure");
    opened(&mut f, 0);
    prepares(&mut f, &[1], &[true]);
    prepares(&mut f, &[1, 2], &[true; 2]);
    prepares(&mut f, &[1, 2, 3], &[true, true, false]);
    let asked = memory(&mut f, 100, json!({"opportunistic": 300, "nextPrepared": true}), &[true, true, true, false]);
    assert_eq!(asked, [folders(&[0, 1, 2, 3])]);
    assert_eq!(warm(&f), [1, 2, 3]);
    assert_eq!(memory(&mut f, 80, json!({"opportunistic": 100, "nextPrepared": true}), &[true, true, false, false]).len(), 1);
    assert_eq!(warm(&f), [1, 2], "the farthest was given up");
    assert_eq!(memory(&mut f, 60, json!({"opportunistic": 100, "nextPrepared": true}), &[]).len(), 0, "nothing changed of what is prepared");
}

// A Performance opened elsewhere (the Library, another client) that the setlist holds: its neighbors are prepared too; one the
// setlist does not hold asks for none. The report of a slot opened here is no switch of its own.
#[test]
fn a_performance_opened_elsewhere_prepares_its_neighbors() {
    let mut f = fixture("ahead-elsewhere");
    let report = |f: &mut Fixture, id: &str| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
        let mut asked = vec![];
        while let Some(r) = f.engine.try_request(WAIT) {
            if r["method"] == "performance.prepare" {
                asked.push(r["params"]["directories"].clone());
            }
            f.reply(&r, json!({"result": if r["method"] == "performance.info" { json!({"id": id, "name": id}) } else { json!({}) }}));
        }
        asked
    };
    assert_eq!(report(&mut f, "p1"), [folders(&[2]), folders(&[2, 0])], "reopened at the engine's start, after none was");
    assert_eq!(report(&mut f, "p5"), [folders(&[6]), folders(&[6, 4])]);
    assert_eq!(warm(&f), [6]);
    assert_eq!(report(&mut f, "other").len(), 0);
    assert_eq!(warm(&f), Vec::<i32>::new());
    opened(&mut f, 2);
    quiet(&mut f);
    assert_eq!(report(&mut f, "p2").len(), 0, "opened here");
}

// An edit that changes the neighbors prepares the new ones; one that does not asks nothing.
#[test]
fn an_edit_prepares_the_new_neighbors() {
    let mut f = fixture("ahead-edit");
    opened(&mut f, 0);
    prepares(&mut f, &[1], &[true]);
    prepares(&mut f, &[1, 2], &[true, false]);
    super::setlist_manage::bar_press(&mut f, "Edit");
    state(&f).invoke_tapped_slot(1);
    state(&f).invoke_tapped_editor(1); // Delete: the slot after the one playing is empty now
    let mut asked = vec![];
    let save = f.engine.request();
    let mut kept = save["params"]["setlist"].clone();
    kept["info"]["id"] = json!("ahead-edit-1");
    f.reply(&save, json!({"result": {"id": "ahead-edit-1"}}));
    while let Some(r) = f.engine.try_request(WAIT) {
        let result = match r["method"].as_str() {
            Some("library.query") => json!({"items": [{"id": "ahead-edit-1", "name": "Night 1"}], "total": 1}),
            Some("setlists.get") => json!({"setlist": kept}),
            Some("performance.prepare") => {
                asked.push(r["params"]["directories"].clone());
                json!({"prepared": true, "held": [false]})
            }
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
    assert_eq!(asked, [folders(&[2]), folders(&[2, 3])]);
    // A slot added at the bank's end changes none of them.
    state(&f).invoke_tapped_editor(0);
    saved(&mut f, "ahead-edit-1");
    assert!(!slots(&f).is_empty());
}

// A UI started again beside an engine that has them warm asks once, when it has read what is where; nothing is prepared.
#[test]
fn a_ui_started_again_asks_what_is_warm() {
    let mut f = Fixture::new("ahead-again");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(2); // Setlist
    let performances: Vec<_> = (0..8).map(|i| json!({"id": format!("p{i}"), "name": song(i), "color": "", "path": format!("/lib/p{i}")})).collect();
    let mut warmth = vec![];
    while let Some(r) = f.engine.try_request(WAIT) {
        let result = match (r["method"].as_str().unwrap(), r["params"]["kind"].as_str(), r["params"]["type"].as_str()) {
            ("performance.info", ..) => json!({"id": "p1", "name": "p1"}),
            ("library.query", Some("performance"), _) => json!({"items": performances, "total": 8}),
            ("library.query", _, Some("oscairn.setlist")) => json!({"items": [{"id": "s", "name": "Night"}], "total": 1}),
            ("setlists.get", ..) => json!({"setlist": doc("s", "Night", "grid", 1, 8)}),
            ("performance.warmth", ..) => {
                warmth.push(r["params"]["directories"].clone());
                json!({"warm": [true, true, false, false, false]})
            }
            ("performance.prepare", ..) => panic!("nothing was opened: {r}"),
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
    assert_eq!(warmth, [folders(&[1, 2, 0, 3, 4])]);
    assert_eq!(warm(&f), [2, 3]);
}

// The icon as drawn on the FANTOM (1280 x 720 at 1.55), on tiles with two-line names and on list rows: all it adds to a slot
// is inside the corner kept for it (a list row's right end), where nothing of the name, the note or the number is, and it is
// large enough to see from playing distance. Pictures of both, in the dark theme and the light one.
#[test]
fn the_warm_icon_has_its_corner_to_itself() {
    for (mode, rows, count) in [("grid4", 4, 16), ("list", 0, 4)] {
        let mut d = doc(&format!("ahead-icon-{mode}-1"), "Night 1", mode, 1, count);
        for i in 0..4 {
            d["pages"][0]["slots"][i]["name"] = json!("Jazz Organ / Leslie fast and a long name past the end of its row");
        }
        let mut f = on_setlist_doc(&format!("ahead-icon-{mode}"), 1, d);
        f.screen.set_scale(1.55);
        for _ in 0..3 {
            f.screen.frame();
        }
        opened(&mut f, 0);
        prepares(&mut f, &[1], &[true]);
        prepares(&mut f, &[1, 2], &[true; 2]);
        prepares(&mut f, &[1, 2, 3], &[true, true, false]);
        assert_eq!(warm(&f), [1, 2, 3]);
        f.screen.frame();
        for theme in ["oscairn-light", "oscairn-dark"] {
            theme::apply(&f.screen.ui, &theme::chosen(&theme::Places::default(), theme, ""));
            f.screen.frame();
            f.screen.frame();
            png(&f.screen, &format!("setlist-warm-{mode}-{theme}"));
        }
        let marked = f.screen.pixels.clone();
        memory(&mut f, 100, json!({"opportunistic": 1}), &[true, false, false, false]);
        f.screen.frame();
        assert_eq!(warm(&f), [1]);
        let (pad, icon) = (f.screen.ui.global::<Theme>().get_pad() * 1.55, f.screen.ui.global::<Theme>().get_icon() * 0.7 * 1.55);
        for i in [1, 2] {
            let (x, y, w, h) = slot_box(&f, 1.55, rows, i);
            let corner = (x + w - pad - icon, if rows == 0 { y + (h - icon) / 2. } else { y + pad }, icon, icon);
            let mut drawn = [usize::MAX, usize::MAX, 0, 0];
            for py in y as usize..(y + h) as usize {
                for px in x as usize..(x + w) as usize {
                    if marked[py * f.screen.w + px] != f.screen.pixels[py * f.screen.w + px] {
                        // A list row's name is cut earlier to leave the icon room.
                        let inside = px as f32 >= corner.0 - 1. && px as f32 <= corner.0 + icon + 1. && py as f32 >= corner.1 - 1. && py as f32 <= corner.1 + icon + 1.;
                        assert!(inside || rows == 0, "{mode} slot {}: something but the icon changed at {px}, {py}", i + 1);
                        if inside {
                            drawn = [drawn[0].min(px), drawn[1].min(py), drawn[2].max(px + 1), drawn[3].max(py + 1)];
                        }
                    }
                }
            }
            assert!(drawn[2] > drawn[0] + 10 && drawn[3] > drawn[1] + 14, "{mode} slot {}: the icon is drawn: {drawn:?}", i + 1);
            let fill = f.screen.pixels[(y + h - 6.) as usize * f.screen.w + (x + w / 2.) as usize];
            if rows != 0 {
                assert_eq!(ink(&f, corner, (fill.r, fill.g, fill.b), |_, _| false), None, "{mode} slot {}: nothing else is in its corner", i + 1);
            }
        }
    }
}
