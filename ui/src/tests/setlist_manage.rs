// SPDX-License-Identifier: AGPL-3.0-or-later
//! The setlist chooser (issue #353; what issue #41's Manage menu did with a setlist has its place there): every setlist over the
//! slots, and New, Rename, Description, Tags, Color, Duplicate, Export, Import and Delete. Each is reached with panel moves only
//! (the dial over the chooser's lines, the keys of the typing keyboard) and by touch, and asserted by the request the engine
//! received. And what holds for every edit: the slot playing, opening and waiting followed, a refused save.

use super::setlist_bar::*;
use super::*;
use crate::{Bar, KeyboardState, NoticeState};
use serde_json::Value;
use slint::platform::Key;
use std::time::Duration;

/// The engine answers a save with `id`, then gives back what the app asks to read again: the setlists (the one saved) and the
/// setlist. Returns the document the save carried.
pub(super) fn saved(f: &mut Fixture, id: &str) -> Value {
    let save = f.engine.request();
    assert_eq!(save["method"], "setlists.save", "{save}");
    let sent = save["params"]["setlist"].clone();
    f.reply(&save, json!({"result": {"id": id}}));
    let mut kept = sent.clone();
    kept["info"]["id"] = json!(id);
    read_again(f, &[kept]);
    sent
}

/// Answers the reads that follow a change: the setlists listed are `docs`, `setlists.get` gives the one asked for.
fn read_again(f: &mut Fixture, docs: &[Value]) {
    while let Some(r) = f.engine.try_request(Duration::from_millis(60)) {
        let result = match r["method"].as_str() {
            Some("library.query") => json!({"items": docs.iter().map(|d| json!({"id": d["info"]["id"], "name": d["info"]["name"]})).collect::<Vec<_>>(), "total": docs.len()}),
            Some("setlists.get") => json!({"setlist": docs.iter().find(|d| d["info"]["id"] == r["params"]["id"]).expect("a setlist that was kept")}),
            _ => json!({}),
        };
        f.reply(&r, json!({"result": result}));
    }
}

/// The top bar's cursor onto the action `label`, by the third pane, and a press; then the cursor is left where it was.
pub(super) fn bar_press(f: &mut Fixture, label: &str) {
    let at = |ui: &Shell| ui.global::<Bar>().get_actions().iter().find(|a| a.cursor).map(|a| a.label.to_string());
    let ui = &f.screen.ui;
    shell::act(Action::Move { pane: Some(2), by: 1 });
    let mut moves = 0;
    while at(ui).as_deref() != Some(label) {
        shell::act(Action::Move { pane: Some(2), by: 1 });
        moves += 1;
        assert!(moves < 20, "the bar's cursor never reached {label}");
    }
    shell::act(Action::Confirm(None));
    f.screen.frame(); // the menu is drawn: it holds the rows that fit
}

/// Past the bar's last stop is the screen's own cursor again.
pub(super) fn leave_bar(f: &Fixture) {
    let mut moves = 0;
    while f.screen.ui.global::<Bar>().get_actions().iter().any(|a| a.cursor) || f.screen.ui.global::<Bar>().get_back_cursor() || f.screen.ui.global::<Bar>().get_quick_cursor() {
        shell::act(Action::Move { pane: Some(2), by: 1 });
        moves += 1;
        assert!(moves < 20, "the bar kept the cursor");
    }
}

/// The row `label` of the open menu chosen: the dial to it, a press. A disabled row cannot be reached, which the loop reports.
pub(super) fn choose(f: &mut Fixture, label: &str) {
    for _ in 0..400 {
        let rows: Vec<_> = menu(f).get_rows().iter().collect();
        let (at, to) = (rows.iter().position(|r| r.cursor), rows.iter().position(|r| r.label == label));
        match (at, to) {
            (Some(a), Some(t)) if a == t => {
                shell::act(Action::Confirm(None));
                f.screen.frame();
                return;
            }
            (Some(a), Some(t)) => shell::act(Action::Move { pane: None, by: if t > a { 1 } else { -1 } }),
            _ => shell::act(Action::Move { pane: None, by: 1 }),
        }
    }
    panic!("{label} was not reached in the menu: {:?}", menu(f).get_rows().iter().map(|r| (r.label.to_string(), r.enabled)).collect::<Vec<_>>());
}

/// What the open menu offers: label and whether it can be chosen.
fn offered(f: &Fixture) -> Vec<(String, bool)> {
    menu(f).get_rows().iter().map(|r| (r.label.to_string(), r.enabled)).collect()
}

pub(super) fn panel(f: &Fixture) -> crate::SetlistPanelState<'_> {
    f.screen.ui.global::<crate::SetlistPanelState>()
}

/// The lines of the open panel the window has (the list's near its view): what each says, its value, whether it can be pressed,
/// and whether the cursor is on it.
pub(super) fn lines(f: &Fixture) -> Vec<(String, String, bool, bool)> {
    let p = panel(f);
    let row = |r: crate::SettingData| (r.label.to_string(), r.value.to_string(), !r.off, r.cursor);
    p.get_items().iter().map(row).chain(p.get_buttons().iter().map(|b| (b.label.to_string(), b.text.to_string(), b.enabled, b.cursor))).chain(p.get_side().iter().map(row)).collect()
}

pub(super) fn line(f: &Fixture, label: &str) -> (String, String, bool, bool) {
    lines(f).into_iter().find(|l| l.0 == label).unwrap_or_else(|| panic!("no {label} in {:?}", lines(f)))
}

/// The dial to the open panel's line `label`, and ENTER.
pub(super) fn dial_line(f: &mut Fixture, label: &str) {
    shell::act(Action::Move { pane: None, by: -1000 });
    for _ in 0..200 {
        if lines(f).iter().any(|l| l.0 == label && l.3) {
            shell::act(Action::Confirm(None));
            f.screen.frame();
            return;
        }
        shell::act(Action::Move { pane: None, by: 1 });
    }
    panic!("the dial never reached {label}: {:?}", lines(f));
}

/// A tap on the open panel's line `label`, which its list's view shows.
pub(super) fn tap_line(f: &mut Fixture, label: &str) {
    let p = panel(f);
    let near = p.get_items().row_count();
    let at = lines(f).iter().position(|l| l.0 == label).unwrap_or_else(|| panic!("no {label} in {:?}", lines(f)));
    let at = if at < near { p.get_offset() as usize / 1000 + at } else { p.get_total() as usize + at - near };
    p.invoke_tapped(at as i32);
    f.screen.frame();
}

/// The chooser, opened by the dial (the setlist bar's first stop) if it is not open, and its line `label` pressed.
pub(super) fn chooser(f: &mut Fixture, label: &str) {
    if !panel(f).get_open() {
        shell::act(Action::Move { pane: Some(0), by: -10 });
        shell::act(Action::Confirm(None));
        f.screen.frame();
    }
    assert!(panel(f).get_open() && panel(f).get_modal(), "the chooser is open over the slots");
    dial_line(f, label);
}

/// The top bar's Edit tapped: editor mode on, or off.
fn edit(f: &mut Fixture) {
    let at = f.screen.ui.global::<Bar>().get_actions().iter().position(|a| a.label == "Edit").expect("Edit is on the bar");
    f.screen.ui.global::<Bar>().invoke_action(at as i32);
    f.screen.frame();
}

/// The editor bar's `label` tapped, with the slot `row` selected.
fn edit_slot(f: &mut Fixture, row: i32, label: &str) {
    state(f).invoke_tapped_slot(row);
    let at = state(f).get_editor().iter().position(|s| s.text == label).expect("on the editor bar");
    state(f).invoke_tapped_editor(at as i32);
}

/// Editor mode, and the banks screen's line `label` tapped.
fn edit_bank(f: &mut Fixture, label: &str) {
    if !state(f).get_editing() {
        edit(f);
    }
    if !panel(f).get_open() {
        state(f).invoke_tapped_stop(2);
        f.screen.frame();
    }
    tap_line(f, label);
}

pub(super) fn type_text(f: &Fixture, text: &str) {
    let ui = &f.screen.ui;
    assert!(ui.global::<KeyboardState>().get_open(), "the keyboard is asked for");
    for _ in 0..ui.global::<KeyboardState>().get_before().chars().count() {
        assert!(shell::key(&slint::SharedString::from(Key::Backspace)));
    }
    for ch in text.chars() {
        assert!(shell::key(&ch.to_string()));
    }
    assert!(shell::key(&slint::SharedString::from(Key::Return)));
}

/// The slot titled `title` has the cursor, by the dial over the slots (the second pane): the first move shows the cursor, then
/// the distance to the slot.
pub(super) fn cursor_on(f: &Fixture, title: &str) {
    leave_bar(f);
    if !slots(f).iter().any(|s| s.cursor) {
        shell::act(Action::Move { pane: Some(1), by: 1 });
    }
    let at = slots(f).iter().position(|s| s.cursor).expect("the cursor is on a slot");
    let to = slots(f).iter().position(|s| s.title == title).unwrap_or_else(|| panic!("{title} is not in the view: {:?}", titles(f)));
    shell::act(Action::Move { pane: Some(1), by: to as i32 - at as i32 });
    assert!(slots(f)[to].cursor, "the cursor is on {title}");
}

fn titles(f: &Fixture) -> Vec<String> {
    slots(f).iter().map(|s| s.title.to_string()).collect()
}

pub(super) fn names_of(setlist: &Value, bank: usize) -> Vec<String> {
    setlist["pages"][bank]["slots"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap_or("(empty)").to_string()).collect()
}

fn fixture(name: &str, banks: usize) -> Fixture {
    let f = on_setlist(name, 2, "list", banks, 4);
    shell::set_text_on_screen(false);
    f
}

// The first stop of the setlist bar opens the chooser over the slots: every setlist, the one open ticked and under the cursor, and
// what can be done; nothing is asked of the engine by it, and EXIT and Back close it with the cursor on the stop it was opened
// from. The top bar has no Manage.
#[test]
fn the_chooser_lists_the_setlists_and_what_is_done_with_one() {
    let mut f = fixture("choose-open", 2);
    let labels: Vec<String> = f.screen.ui.global::<Bar>().get_actions().iter().map(|a| a.label.to_string()).collect();
    assert!(labels.contains(&"Play".into()) && labels.contains(&"Edit".into()) && !labels.contains(&"Manage".into()), "{labels:?}");
    shell::act(Action::Move { pane: Some(0), by: -10 });
    assert!(!panel(&f).get_open(), "the cursor opens nothing");
    shell::act(Action::Confirm(None));
    f.screen.frame();
    assert!(panel(&f).get_open() && panel(&f).get_modal() && !menu(&f).get_open());
    let said: Vec<_> = lines(&f).into_iter().map(|l| l.0).collect();
    assert_eq!(said, ["Night 1", "Night 2", "Go to...", "New setlist...", "Rename...", "Description...", "Tags...", "Color...", "Duplicate", "Export...", "Import...", "Delete...", "Close"]);
    assert_eq!((line(&f, "Night 1").1.as_str(), line(&f, "Night 1").3, line(&f, "Night 2").1.as_str()), ("✓", true, ""));
    assert!(lines(&f).iter().all(|l| l.2), "a setlist is open: everything can be done");
    shell::act(Action::Cancel(None));
    assert!(!panel(&f).get_open() && f.screen.ui.get_screen() == 1 && stops(&f)[0].cursor, "EXIT closes the chooser and stays");
    shell::act(Action::Confirm(None));
    f.screen.ui.global::<Bar>().invoke_back_tapped();
    assert!(!panel(&f).get_open() && f.screen.ui.get_screen() == 1, "and so does Back");
    asks_nothing(&mut f, "opening and closing the chooser");
}

// By touch: a tap on the stop, on a setlist (opened, the chooser gone), and beside the panel (closed, nothing opened).
#[test]
fn the_chooser_by_touch() {
    let mut f = fixture("choose-touch", 2);
    state(&f).invoke_tapped_stop(0);
    f.screen.frame(); // the list's view is measured
    tap_line(&mut f, "Night 2");
    let get = f.engine.request();
    assert_eq!((get["method"].as_str(), get["params"]["id"].as_str()), (Some("setlists.get"), Some("choose-touch-2")));
    f.reply(&get, json!({"result": {"setlist": doc("choose-touch-2", "Night 2", "list", 1, 3)}}));
    quiet(&mut f);
    assert!(!panel(&f).get_open() && stops(&f)[0].text == "Night 2");
    state(&f).invoke_tapped_stop(0);
    for _ in 0..3 {
        f.screen.frame();
    }
    touch(&f, 6., 400.); // the dimmed edge
    assert!(!panel(&f).get_open(), "a touch beside the panel closes it");
    state(&f).invoke_tapped_stop(0);
    for _ in 0..3 {
        f.screen.frame();
    }
    let margin = f.screen.ui.global::<crate::Theme>().get_margin();
    touch(&f, 2. * margin + 4., f.screen.ui.get_content_top() + 2. * margin + 4.); // the panel's own margin
    assert!(panel(&f).get_open(), "a touch on the panel itself does not");
    asks_nothing(&mut f, "touching beside the lines");
}

/// A finger down and up at (x, y) of the window.
pub(super) fn touch(f: &Fixture, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let (position, button) = (slint::LogicalPosition::new(x, y), PointerEventButton::Left);
    f.screen.ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    f.screen.ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
}

// Import starts the Library's own file chooser for a package or an archive, and nothing of the Setlist's; Back out of it is the
// Setlist, whose lists are read again: what came in shows.
#[test]
fn import_is_the_librarys_and_what_came_shows() {
    let mut f = fixture("choose-import", 2);
    chooser(&mut f, "Import...");
    assert_eq!(f.screen.ui.get_screen(), 13, "the Library");
    assert_eq!(title(&f.screen.ui).split(" › ").next(), Some("Library"));
    assert!(super::library::labels(&f.screen.ui)[0].contains("Up"), "its file chooser: {:?}", super::library::labels(&f.screen.ui));
    quiet(&mut f);
    f.screen.ui.global::<Bar>().invoke_back_tapped();
    assert_eq!(f.screen.ui.get_screen(), 1, "back on the Setlist, not Home");
    read_again(&mut f, &[doc("choose-import-1", "Night 1", "list", 2, 4), doc("new", "From a friend", "list", 1, 2)]);
    chooser(&mut f, "From a friend");
    assert_eq!(f.engine.request()["params"]["id"], "new");
    // The Library opened from Home goes back Home, as ever.
    shell::goto(shell::Screen::Library);
    f.screen.ui.global::<Bar>().invoke_back_tapped();
    assert_eq!(f.screen.ui.get_screen(), 0);
}

// More setlists than the chooser's view: the dial scrolls to the last, and a drag moves the list and lets the cursor go.
#[test]
fn a_long_list_of_setlists_scrolls() {
    let mut f = on_setlist("choose-long", 30, "list", 1, 4);
    state(&f).invoke_tapped_stop(0);
    for _ in 0..3 {
        f.screen.frame();
    }
    let p = panel(&f);
    assert!(p.get_total() == 30 && p.get_view() < 30_000 && (p.get_items().row_count() as i32) < 30, "only the rows near the view are made");
    p.invoke_scrolled(4500);
    assert_eq!(panel(&f).get_offset(), 4500, "half a row is a place too");
    assert!(lines(&f).iter().any(|l| l.3 && l.0 == "New setlist..."), "the cursor waits off the list: {:?}", lines(&f));
    dial_line(&mut f, "Night 30");
    assert_eq!(f.engine.request()["params"]["id"], "choose-long-30");
}

// A new setlist is named on the keyboard and saved as a document of one empty bank; it is the one shown after.
#[test]
fn a_new_setlist_is_named_and_saved() {
    let mut f = fixture("manage-new", 2);
    chooser(&mut f, "New setlist...");
    assert_eq!(f.screen.ui.global::<KeyboardState>().get_title(), "New setlist");
    type_text(&f, "Opening Night");
    let sent = saved(&mut f, "made-1");
    assert_eq!((sent["info"]["id"].as_str(), sent["info"]["name"].as_str()), (Some(""), Some("Opening Night")), "no id: a new setlist");
    assert_eq!(sent["pages"].as_array().map(Vec::len), Some(1));
    assert_eq!(sent["pages"][0]["slots"].as_array().map(Vec::len), Some(0), "an empty bank");
    assert_eq!(stops(&f)[0].text, "Opening Night", "the new setlist is shown");
    assert!(slots(&f).is_empty());
    // Nothing typed: nothing made, and said.
    chooser(&mut f, "New setlist...");
    type_text(&f, "");
    asks_nothing(&mut f, "a new setlist with no name");
    // The keyboard canceled: nothing made.
    chooser(&mut f, "New setlist...");
    shell::act(Action::Cancel(None));
    asks_nothing(&mut f, "a new setlist canceled");
}

// Rename, tags and color change the setlist's info and keep the rest of the document as it was.
#[test]
fn a_setlist_is_renamed_tagged_and_colored() {
    let mut f = fixture("manage-info", 2);
    let was = doc("manage-info-1", "Night 1", "list", 2, 4);
    chooser(&mut f, "Rename...");
    assert_eq!(f.screen.ui.global::<KeyboardState>().get_before(), "Night 1", "it starts with the name");
    type_text(&f, "Friday");
    let sent = saved(&mut f, "manage-info-1");
    assert_eq!(sent["info"]["name"], "Friday");
    assert_eq!(sent["info"]["id"], "manage-info-1", "saved over the same setlist");
    assert_eq!(sent["pages"], was["pages"], "the banks are as they were");
    assert_eq!(stops(&f)[0].text, "Friday");
    chooser(&mut f, "Tags...");
    type_text(&f, "live, club, live");
    let sent = saved(&mut f, "manage-info-1");
    assert_eq!(sent["info"]["tags"], json!(["live", "club"]), "each once, trimmed");
    assert_eq!(sent["info"]["name"], "Friday", "the name kept by the first save");
    chooser(&mut f, "Color...");
    choose(&mut f, "Blue");
    let sent = saved(&mut f, "manage-info-1");
    assert_eq!(sent["info"]["color"], "#3e63dd");
    assert_eq!(sent["info"]["tags"], json!(["live", "club"]), "the tags kept");
}

// A setlist's description is asked on the keyboard and saved in the document's info, the banks kept.
#[test]
fn a_setlist_description_is_saved() {
    let mut f = fixture("manage-description", 2);
    let was = doc("manage-description-1", "Night 1", "list", 2, 4);
    chooser(&mut f, "Description...");
    assert_eq!(f.screen.ui.global::<KeyboardState>().get_before(), "", "it starts with no description");
    type_text(&f, "Two sets at the Crown");
    let sent = saved(&mut f, "manage-description-1");
    assert_eq!(sent["info"]["description"], "Two sets at the Crown");
    assert_eq!(sent["info"]["id"], "manage-description-1", "saved over the same setlist");
    assert_eq!(sent["pages"], was["pages"], "the banks are as they were");
}

// Duplicate is the engine's library.copy of the setlist open, and the copy is shown after; Delete asks first, and only the
// first choice sends library.delete.
#[test]
fn a_setlist_is_duplicated_and_deleted() {
    let mut f = fixture("manage-copy", 2);
    chooser(&mut f, "Duplicate");
    let copy = f.engine.request();
    assert_eq!((copy["method"].as_str(), copy["params"].clone()), (Some("library.copy"), json!({"id": "manage-copy-1"})));
    f.reply(&copy, json!({"result": {"id": "manage-copy-9"}}));
    let mut second = doc("manage-copy-9", "Night 1 copy", "list", 2, 4);
    second["info"]["id"] = json!("manage-copy-9");
    read_again(&mut f, &[doc("manage-copy-1", "Night 1", "list", 2, 4), second]);
    assert_eq!(stops(&f)[0].text, "Night 1 copy", "the copy is shown");
    // Delete, then Cancel: no request.
    chooser(&mut f, "Delete...");
    assert!(f.screen.ui.global::<NoticeState>().get_open());
    assert!(f.screen.ui.global::<NoticeState>().get_title().contains("Night 1 copy"), "{}", f.screen.ui.global::<NoticeState>().get_title());
    shell::act(Action::Cancel(None));
    asks_nothing(&mut f, "a delete canceled");
    // Delete, then the first choice.
    chooser(&mut f, "Delete...");
    let choices: Vec<_> = f.screen.ui.global::<NoticeState>().get_choices().iter().map(|c| c.to_string()).collect();
    assert_eq!(choices[0], "Delete");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    let delete = f.engine.request();
    assert_eq!((delete["method"].as_str(), delete["params"].clone()), (Some("library.delete"), json!({"id": "manage-copy-9"})));
    f.reply(&delete, json!({"result": {"accepted": true}}));
    read_again(&mut f, &[doc("manage-copy-1", "Night 1", "list", 2, 4)]);
    assert_eq!(stops(&f)[0].text, "Night 1", "the one left is shown");
    // The last one deleted: nothing to show, and what needs a setlist is off.
    chooser(&mut f, "Delete...");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    let delete = f.engine.request();
    assert_eq!(delete["params"], json!({"id": "manage-copy-1"}));
    f.reply(&delete, json!({"result": {"accepted": true}}));
    read_again(&mut f, &[]);
    assert_eq!((stops(&f)[0].text.as_str(), slots(&f).len()), ("No setlist", 0));
    let on: Vec<_> = lines(&f).into_iter().filter(|l| l.2).map(|l| l.0).collect();
    assert_eq!(on, ["New setlist...", "Import...", "Close"], "a new one can be made or brought in");
    tap_line(&mut f, "Delete...");
    assert!(!f.screen.ui.global::<NoticeState>().get_open(), "what is off does nothing");
    asks_nothing(&mut f, "a line that is off");
}

// Plays slot 1 (p1) to make it the slot being stepped from (`current`), makes the edit `change` in editor mode (saved and read
// again), leaves editor mode, then steps `by`: the step is the one past where the edit left the slot, proving Previous/Next
// stepped from the right slot after the document changed (issue #338).
fn plays_then(f: &mut Fixture, id: &str, change: impl FnOnce(&mut Fixture), by: i32, want: &str) {
    state(f).invoke_tapped_slot(1);
    let load = f.engine.request();
    assert_eq!(load["params"]["id"], "p1", "{load}");
    f.reply(&load, json!({"result": {}}));
    quiet(f);
    edit(f);
    change(f);
    saved(f, id);
    edit(f);
    assert!(!state(f).get_editing());
    shell::act(Action::Page(by)); // Next (or Previous): what follows the slot `current` points at
    let next = f.engine.request();
    assert_eq!(next["params"]["id"], want, "stepped from the slot that was playing: {next}");
    f.reply(&next, json!({"result": {}}));
    quiet(f);
}

// Moving or deleting the slot being stepped from re-maps `current` to where that slot is now (or, if it is gone, to where the
// engine's open Performance is, else none): Previous/Next do not step from a stale position until the engine reasserts the
// open Performance.
#[test]
fn step_follows_a_slot_moved_removed_or_banked() {
    let to = |row: i32| {
        move |f: &mut Fixture| {
            edit_slot(f, 1, "Move");
            state(f).invoke_tapped_slot(row);
        }
    };
    let mut f = fixture("remap-down", 1);
    plays_then(&mut f, "remap-down-1", to(2), 1, "p3"); // p1 down one: the slot after where it came from
    let mut f = fixture("remap-up", 1);
    plays_then(&mut f, "remap-up-1", to(0), 1, "p0"); // p1 up one: the slot that was before it
    let mut f = fixture("remap-remove", 1);
    plays_then(&mut f, "remap-remove-1", |f| edit_slot(f, 1, "Delete"), 1, "p0"); // p1 gone: none to step from, the first slot
    let mut f = fixture("remap-bank", 2);
    plays_then(&mut f, "remap-bank-1", |f| edit_bank(f, "Move down"), 1, "p2"); // p1 now in the second bank: the slot after it there
    let mut f = fixture("remap-to-bank", 2);
    let across = |f: &mut Fixture| {
        edit_slot(f, 1, "Move");
        state(f).invoke_tapped_stop(4); // Next: the second bank
        state(f).invoke_tapped_slot(3);
    };
    plays_then(&mut f, "remap-to-bank-1", across, -1, "p6"); // p1 last of the second bank: Previous is the slot before it there
}

// A slot tapped while another opens is queued by index, and the opening slot is named by index: an edit that changes the
// document moves both with the slot they pointed at, so the queued load opens the Performance chosen and the loading chip
// names it, not whatever slot now sits at the old index (issue #489).
#[test]
fn a_queued_slot_follows_an_edit() {
    let mut f = on_setlist("queue-edit", 2, "list", 1, 6);
    shell::set_text_on_screen(false);
    // Slot 5 (p4) is tapped twice: it opens, and the second tap queues it.
    state(&f).invoke_tapped_slot(4);
    let load = f.engine.request();
    assert_eq!(load["params"]["id"], "p4", "{load}");
    state(&f).invoke_tapped_slot(4);
    // A slot before it is emptied, then removed, while the load is still unanswered.
    edit(&mut f);
    for left in [6, 5] {
        edit_slot_delete(&mut f, left);
    }
    assert_eq!(f.screen.ui.global::<Bar>().get_loading(), "Loading Song 4", "the chip names the slot opening");
    // The load answers: the queued slot opens, which is p4, not the slot that took its index (p5).
    f.reply(&load, json!({"result": {}}));
    let next = f.engine.request();
    assert_eq!(next["params"]["id"], "p4", "{next}");
    f.reply(&next, json!({"result": {}}));
    quiet(&mut f);
}

/// Delete on the second slot, which leaves `left` slots in the bank.
fn edit_slot_delete(f: &mut Fixture, left: usize) {
    if left == slots(f).len() {
        edit_slot(f, 1, "Delete");
    } else {
        // The empty slot is still the one selected: a tap on it would open the picker.
        let at = state(f).get_editor().iter().position(|s| s.text == "Delete").expect("on the editor bar");
        state(f).invoke_tapped_editor(at as i32);
    }
    saved(f, "queue-edit-1");
    assert_eq!(slots(f).len(), left);
}

// A refusal of the save is said in the top bar and nothing else changes.
#[test]
fn a_refused_save_is_said() {
    let mut f = fixture("manage-refused", 2);
    edit_bank(&mut f, "Add bank");
    let save = f.engine.request();
    f.reply(&save, json!({"error": {"code": -32602, "message": "a setlist holds at most 1000 slots"}}));
    assert!(f.screen.ui.global::<Bar>().get_notice().contains("1000"), "{}", f.screen.ui.global::<Bar>().get_notice());
    asks_nothing(&mut f, "a refused save");
    assert_eq!(stops(&f)[1].text, "Set 1  1/2", "the setlist as it was");
}

// A refused save leaves nothing changed, so a later read of the same setlist must not move `current` back to the slot it
// pointed at when the edit began: the playing mark stays on the slot playing (issue #491).
#[test]
fn a_refused_save_keeps_the_playing_slot_when_read_again() {
    // The engine's open Performance reported: a graph.changed asks for it, and the answer says which is open.
    fn reported(f: &mut Fixture, id: &str) {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "graph.changed", "params": {}})));
        f.pump();
        // A load asks for the next one to be prepared first; the Performance is asked for on its own after that.
        let mut r = f.engine.request();
        if r["method"] == "performance.prepare" {
            f.reply(&r, json!({"result": {}}));
            r = f.engine.request();
        }
        assert_eq!(r["method"], "performance.info", "{r}");
        f.reply(&r, json!({"result": {"id": id, "name": format!("Song {id}"), "unsaved": false}}));
    }
    let playing = |f: &Fixture| slots(f).iter().filter(|s| s.playing).map(|s| s.number).collect::<Vec<_>>();
    // Plays the slot `row` (0-based): the load, then the engine's open Performance reported.
    fn plays(f: &mut Fixture, row: i32, id: &str) {
        state(f).invoke_tapped_slot(row);
        let load = f.engine.request();
        assert_eq!((load["method"].as_str(), load["params"]["id"].as_str()), (Some("library.load"), Some(id)), "{load}");
        f.reply(&load, json!({"result": {}}));
        reported(f, id);
        quiet(f);
    }
    let mut f = fixture("manage-refused-remap", 1);
    plays(&mut f, 1, "p1"); // slot 2 plays
    assert_eq!(playing(&f), [2]);
    edit_bank(&mut f, "Add bank"); // the engine refuses it
    let save = f.engine.request();
    f.reply(&save, json!({"error": {"code": -32602, "message": "a setlist holds at most 1000 slots"}}));
    edit(&mut f); // editor mode left
    plays(&mut f, 2, "p2"); // slot 3 plays
    assert_eq!(playing(&f), [3]);
    // The same setlist read again (chosen again, a reconnect): `current` stays on the slot playing.
    state(&f).invoke_tapped_stop(0);
    shell::act(Action::Confirm(None));
    let get = f.engine.request();
    assert_eq!(get["method"], "setlists.get", "{get}");
    f.reply(&get, json!({"result": {"setlist": doc("manage-refused-remap-1", "Night 1", "list", 1, 4)}}));
    quiet(&mut f);
    assert_eq!(playing(&f), [3], "the playing mark stays on the slot playing");
}

// Export is the engine's library.export of the setlist open: the chooser's Export... opens the file chooser over the
// screen (the folder it starts in set for the test), a name is typed on the keyboard, and "Save here" asks the engine for the
// archive to that file, as the Library's chooser does.
#[test]
fn a_setlist_is_exported_from_the_file_chooser() {
    let dir = std::env::temp_dir().join(format!("oscairn-ui-setlist-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut f = fixture("manage-export", 2);
    crate::shell::setlist_files_dir(dir.clone());
    chooser(&mut f, "Export..."); // the file chooser: Up, then what a save asks for
    assert_eq!(offered(&f).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["‹ Up", "Name", "Save here"]);
    // A name, on the keyboard; the chooser shows it is a name to save as.
    choose(&mut f, "Name");
    assert_eq!(f.screen.ui.global::<KeyboardState>().get_title(), "The file's name");
    type_text(&f, "Stage Pack");
    assert!(offered(&f).iter().map(|r| r.0.as_str()).collect::<Vec<_>>().contains(&"Save here"), "the chooser is back after a name");
    // Save here: the archive is the setlist, to the file.
    choose(&mut f, "Save here");
    let export = f.engine.request();
    assert_eq!((export["method"].as_str(), export["params"]["id"].as_str()), (Some("library.export"), Some("manage-export-1")), "{export}");
    assert_eq!(export["params"]["file"], dir.join("Stage Pack.olib").display().to_string());
    f.reply(&export, json!({"result": {"exported": true, "notes": []}}));
    assert!(stops(&f)[0].text == "Night 1", "the setlist is still the one shown");
}

// A read of the same setlist with no edit (chosen again, a reconnect) leaves the queued slot waiting: it opens once the
// load opening answers (issue #489's remap must not drop it).
#[test]
fn a_queued_slot_survives_a_read_with_no_edit() {
    let mut f = on_setlist("queue-reread", 2, "list", 1, 6);
    shell::set_text_on_screen(false);
    state(&f).invoke_tapped_slot(4);
    let load = f.engine.request();
    assert_eq!(load["params"]["id"], "p4", "{load}");
    state(&f).invoke_tapped_slot(4); // queued
    state(&f).invoke_tapped_stop(0);
    shell::act(Action::Confirm(None));
    let get = f.engine.request();
    assert_eq!(get["method"], "setlists.get", "{get}");
    f.reply(&get, json!({"result": {"setlist": doc("queue-reread-1", "Night 1", "list", 1, 6)}}));
    f.reply(&load, json!({"result": {}}));
    let next = f.engine.request();
    assert_eq!((next["method"].as_str(), next["params"]["id"].as_str()), (Some("library.load"), Some("p4")), "{next}");
    f.reply(&next, json!({"result": {}}));
    quiet(&mut f);
}
