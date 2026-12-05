// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist's editor mode (issue #353): Edit on the top bar, the editor bar, a slot selected rather than opened,
//! the picker for an empty slot, Delete, Move and Copy (a taken target swaps, or is replaced after a question, also across
//! banks), Color and Title, and the banks screen with the display settings. Touch and panel moves both.

use super::setlist_bar::*;
use super::setlist_manage::*;
use super::*;
use crate::NoticeState;

fn fixture(name: &str) -> Fixture {
    let f = on_setlist(name, 1, "list", 2, 4);
    shell::set_text_on_screen(false);
    f
}

/// Edit pressed on the top bar, the bar's cursor left.
fn edit_on(f: &mut Fixture) {
    bar_press(f, "Edit");
    leave_bar(f);
}

fn editor(f: &Fixture) -> Vec<(String, bool)> {
    state(f).get_editor().iter().map(|s| (s.text.to_string(), s.enabled)).collect()
}

fn tap(f: &Fixture, row: i32) {
    state(f).invoke_tapped_slot(row);
}

fn button(f: &Fixture, label: &str) {
    let at = state(f).get_editor().iter().position(|s| s.text == label).unwrap_or_else(|| panic!("no {label} in {:?}", editor(f)));
    state(f).invoke_tapped_editor(at as i32);
}

// Edit shows the editor bar and Done (or EXIT) leaves it; a tap selects a slot and loads nothing, so no sound changes.
#[test]
fn edit_mode_is_entered_and_left_and_a_tap_selects() {
    let mut f = fixture("edit-enter");
    assert!(editor(&f).is_empty() && !state(&f).get_editing());
    edit_on(&mut f);
    assert!(state(&f).get_editing());
    assert_eq!(editor(&f).iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["Add slot", "Delete", "Move", "Copy", "Color", "Title", "Done"]);
    tap(&f, 1);
    asks_nothing(&mut f, "a tap in editor mode");
    assert!(slots(&f)[1].cursor, "the slot is selected");
    assert!(editor(&f).iter().all(|e| e.1), "a filled slot is selected: Delete and Move work");
    button(&f, "Done");
    assert!(!state(&f).get_editing() && editor(&f).is_empty());
    // EXIT leaves it too, and a tap opens the Performance again.
    edit_on(&mut f);
    shell::act(Action::Cancel(None));
    assert!(!state(&f).get_editing());
    assert_eq!(f.screen.ui.get_screen(), 1, "EXIT left editor mode, not the screen");
    tap(&f, 1);
    assert_eq!(f.engine.request()["method"], "library.load");
}

// Add slot appends an empty one, which shows a plus; choosing it opens the picker and the Performance chosen fills that slot.
#[test]
fn an_empty_slot_is_filled_from_the_picker() {
    let mut f = fixture("edit-add");
    edit_on(&mut f);
    button(&f, "Add slot");
    let sent = saved(&mut f, "edit-add-1");
    assert!(sent["pages"][0]["slots"][4].is_null(), "an empty slot at the end of the bank");
    assert_eq!(slots(&f).len(), 5);
    assert!(slots(&f)[4].empty);
    tap(&f, 4);
    assert_eq!(menu(&f).get_title(), "Add a Performance");
    choose(&mut f, &song(30));
    let sent = saved(&mut f, "edit-add-1");
    assert_eq!(sent["pages"][0]["slots"][4]["id"], "p30", "that slot, not a new one");
    assert_eq!(sent["pages"][0]["slots"].as_array().unwrap().len(), 5);
    assert_eq!(slots(&f)[4].title, song(30));
}

// Delete empties the selected slot (the slot stays, so the others keep their numbers).
#[test]
fn delete_empties_the_selected_slot() {
    let mut f = fixture("edit-delete");
    edit_on(&mut f);
    tap(&f, 1);
    button(&f, "Delete");
    let sent = saved(&mut f, "edit-delete-1");
    assert!(sent["pages"][0]["slots"][1].is_null());
    assert_eq!(names_of(&sent, 0)[2], song(2), "the next slot did not move");
    assert!(slots(&f)[1].empty);
    assert!(editor(&f)[1].1, "Delete stays on for an empty slot: it removes it");
}

// A slot just added is empty: Delete removes it. Done leaves editor mode and the top bar's Edit is not lit any more (#353).
#[test]
fn an_added_slot_can_be_deleted_and_done_clears_edit() {
    let mut f = fixture("edit-added");
    let edit_lit = |f: &Fixture| f.screen.ui.global::<Bar>().get_actions().iter().find(|a| a.label == "Edit").is_some_and(|a| a.on);
    edit_on(&mut f);
    assert!(edit_lit(&f));
    button(&f, "Add slot");
    saved(&mut f, "edit-added-1");
    assert_eq!(slots(&f).len(), 5);
    button(&f, "Delete");
    let sent = saved(&mut f, "edit-added-1");
    assert_eq!(sent["pages"][0]["slots"].as_array().unwrap().len(), 4, "the empty slot is gone");
    assert_eq!(slots(&f).len(), 4);
    button(&f, "Done");
    assert!(!state(&f).get_editing());
    assert!(!edit_lit(&f), "Edit is not left lit");
}

// Move armed, then another slot: a taken target swaps; across banks too; EXIT leaves the armed Move first.
#[test]
fn move_swaps_with_a_taken_slot_and_reaches_other_banks() {
    let mut f = fixture("edit-move");
    edit_on(&mut f);
    tap(&f, 0);
    button(&f, "Move");
    assert!(slots(&f)[0].armed, "the armed slot is marked");
    tap(&f, 2);
    let sent = saved(&mut f, "edit-move-1");
    assert_eq!(names_of(&sent, 0)[..3], [song(2), song(1), song(0)], "swapped");
    // Across banks: arm, show the next bank by the bar's Next, choose a slot there.
    tap(&f, 1);
    button(&f, "Move");
    state(&f).invoke_tapped_stop(4);
    assert!(!slots(&f).iter().any(|s| s.armed), "the armed slot is on the other bank");
    tap(&f, 0);
    let sent = saved(&mut f, "edit-move-1");
    assert_eq!(names_of(&sent, 1)[0], song(1), "arrived in the other bank");
    assert_eq!(names_of(&sent, 0)[1], song(4), "and the one there is back in the first");
    // EXIT leaves an armed Move and stays in editor mode, then the next leaves editor mode.
    tap(&f, 1);
    button(&f, "Move");
    shell::act(Action::Cancel(None));
    asks_nothing(&mut f, "a canceled Move");
    assert!(state(&f).get_editing() && !slots(&f).iter().any(|s| s.armed));
    shell::act(Action::Cancel(None));
    assert!(!state(&f).get_editing());
}

// The same without touch: the dial to a slot, ENTER on it goes to the editor bar, the dial along it and ENTER presses;
// ENTER on an empty slot opens the picker; the dial down past the last slot reaches the bar and up returns.
#[test]
fn the_editor_is_reached_with_the_dial_and_buttons() {
    let mut f = fixture("edit-dial");
    edit_on(&mut f);
    cursor_on(&f, &song(1));
    shell::act(Action::Confirm(None));
    asks_nothing(&mut f, "ENTER on a filled slot in editor mode");
    assert!(state(&f).get_editor().iter().nth(1).unwrap().cursor, "the cursor is on Delete");
    shell::act(Action::Move { pane: None, by: 1 }); // Move
    shell::act(Action::Confirm(None));
    assert!(slots(&f)[1].armed);
    shell::act(Action::Move { pane: None, by: -1 }); // back to Delete
    shell::act(Action::Move { pane: None, by: -1 }); // Add slot
    shell::act(Action::Move { pane: None, by: -1 }); // up out of the bar onto the selected slot
    assert!(slots(&f)[1].cursor);
    shell::act(Action::Move { pane: None, by: 2 });
    shell::act(Action::Confirm(None)); // the armed slot goes here: a swap
    let sent = saved(&mut f, "edit-dial-1");
    assert_eq!(names_of(&sent, 0)[..4], [song(0), song(3), song(2), song(1)]);
    // Down past the last slot reaches the editor bar's first stop, Add slot.
    shell::act(Action::Move { pane: None, by: 10 }); // onto the next bank
    shell::act(Action::Move { pane: None, by: 10 });
    assert!(state(&f).get_editor().iter().next().unwrap().cursor);
    shell::act(Action::Confirm(None));
    let sent = saved(&mut f, "edit-dial-1");
    assert_eq!(sent["pages"][1]["slots"].as_array().unwrap().len(), 5, "Add slot, in the bank shown");
    // ENTER on the empty slot opens the picker.
    assert!(slots(&f)[4].cursor, "the new slot is selected");
    shell::act(Action::Confirm(None));
    assert_eq!(menu(&f).get_title(), "Add a Performance");
}

// Copy armed, then another slot: an empty target takes a copy and the original stays; a taken target is replaced only after
// a question; EXIT leaves an armed Copy first.
#[test]
fn copy_leaves_the_original_and_asks_before_a_taken_target() {
    let mut f = fixture("edit-copy");
    edit_on(&mut f);
    tap(&f, 0);
    button(&f, "Copy");
    assert!(slots(&f)[0].armed, "the armed slot is marked");
    tap(&f, 2);
    asks_nothing(&mut f, "a copy onto a taken slot");
    assert!(f.screen.ui.global::<NoticeState>().get_open(), "a taken target is asked about");
    shell::act(Action::Move { pane: None, by: 1 }); // the notice's cursor onto the first choice
    shell::act(Action::Confirm(None));
    let sent = saved(&mut f, "edit-copy-1");
    assert_eq!(names_of(&sent, 0)[..3], [song(0), song(1), song(0)], "the target holds the copy and the original stays");
    // An empty target takes the copy without a question.
    button(&f, "Add slot");
    saved(&mut f, "edit-copy-1");
    tap(&f, 0);
    button(&f, "Copy");
    tap(&f, 4);
    let sent = saved(&mut f, "edit-copy-1");
    assert_eq!(sent["pages"][0]["slots"][4]["id"], "p0", "the empty slot holds the copy");
    assert_eq!(sent["pages"][0]["slots"][0]["id"], "p0", "and the original is still there");
    // EXIT leaves an armed Copy and stays in editor mode, then the next leaves editor mode.
    tap(&f, 1);
    button(&f, "Copy");
    shell::act(Action::Cancel(None));
    asks_nothing(&mut f, "a canceled Copy");
    assert!(state(&f).get_editing() && !slots(&f).iter().any(|s| s.armed));
    shell::act(Action::Cancel(None));
    assert!(!state(&f).get_editing());
}

// Copy reaches another bank as Move does: armed, the bar's Next, a slot there; the original stays in the first bank.
#[test]
fn copy_reaches_other_banks() {
    let mut f = fixture("edit-copy-bank");
    edit_on(&mut f);
    tap(&f, 1);
    button(&f, "Copy");
    state(&f).invoke_tapped_stop(4); // Next
    tap(&f, 0);
    asks_nothing(&mut f, "a copy onto a taken slot in the other bank");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    let sent = saved(&mut f, "edit-copy-bank-1");
    assert_eq!(names_of(&sent, 1)[0], song(1), "the other bank's slot holds the copy");
    assert_eq!(names_of(&sent, 0)[1], song(1), "and the original stays in the first");
}

// Title acts on the slot under the cursor, not on one a canceled Color menu or an earlier tap was for.
#[test]
fn a_title_goes_to_the_slot_under_the_cursor() {
    let mut f = fixture("edit-title-cursor");
    edit_on(&mut f);
    tap(&f, 1);
    button(&f, "Color");
    shell::act(Action::Cancel(None));
    cursor_on(&f, &song(2));
    button(&f, "Title");
    type_text(&f, "Closer");
    let sent = saved(&mut f, "edit-title-cursor-1");
    assert_eq!(sent["pages"][0]["slots"][2]["label"], "Closer", "the slot under the cursor");
    assert_eq!(sent["pages"][0]["slots"][1]["label"], "", "not the one tapped before");
}

// In editor mode the setlist bar has five stops (Edit before Previous): the dial reaches Next, and up out of the slots lands
// on it, as on the four-stop bar.
#[test]
fn the_dial_reaches_next_on_the_editor_modes_setlist_bar() {
    let mut f = fixture("edit-bar-dial");
    edit_on(&mut f);
    let bar = |f: &Fixture| state(f).get_bar().iter().map(|s| (s.text.to_string(), s.cursor)).collect::<Vec<_>>();
    for _ in 0..6 {
        shell::act(Action::Move { pane: Some(0), by: 1 });
    }
    assert_eq!(bar(&f).iter().position(|s| s.1), Some(4), "the dial along the bar reaches Next: {:?}", bar(&f));
    cursor_on(&f, &song(0));
    shell::act(Action::Move { pane: None, by: -1 });
    assert_eq!(bar(&f).iter().position(|s| s.1), Some(4), "up out of the slots onto Next: {:?}", bar(&f));
    shell::act(Action::Confirm(None));
    assert_eq!(slots(&f)[0].title, song(4), "Next showed the second bank");
    asks_nothing(&mut f, "walking the bar");
}

// Color opens the menu of colors for the selected slot; the one chosen is saved in that slot and the rest of the document
// is kept as it was; None clears it.
#[test]
fn a_slots_color_is_chosen_from_the_menu() {
    let mut f = fixture("edit-color");
    edit_on(&mut f);
    tap(&f, 1);
    button(&f, "Color");
    assert_eq!(menu(&f).get_title(), "Color");
    choose(&mut f, "Red");
    let sent = saved(&mut f, "edit-color-1");
    assert_eq!(sent["pages"][0]["slots"][1]["color"], "#e5484d", "the slot's own color");
    assert_eq!(sent["pages"][0]["slots"][1]["id"], "p1", "the slot is the same one");
    assert_eq!(sent["pages"][0]["slots"][0]["color"], "", "the other slots are untouched");
    button(&f, "Color");
    choose(&mut f, "None");
    let sent = saved(&mut f, "edit-color-1");
    assert_eq!(sent["pages"][0]["slots"][1]["color"], "", "None clears it");
}

// Title asks for the slot's label on the keyboard; what is typed is saved in the slot's label, and empty clears it.
#[test]
fn a_slots_title_is_typed_and_saved() {
    let mut f = fixture("edit-title");
    edit_on(&mut f);
    tap(&f, 1);
    button(&f, "Title");
    type_text(&f, "Opener");
    let sent = saved(&mut f, "edit-title-1");
    assert_eq!(sent["pages"][0]["slots"][1]["label"], "Opener", "the slot's label");
    assert_eq!(sent["pages"][0]["slots"][1]["id"], "p1", "the slot is the same one");
    assert_eq!(slots(&f)[1].title, "Opener", "the slot shows the label");
    button(&f, "Title");
    type_text(&f, "");
    let sent = saved(&mut f, "edit-title-1");
    assert_eq!(sent["pages"][0]["slots"][1]["label"], "", "an empty title clears the label");
}

fn banks(f: &Fixture) -> Vec<(String, bool, i32)> {
    state(f).get_bank_list().iter().map(|r| (r.text.to_string(), r.cursor, r.kind)).collect()
}

/// The banks screen's row `label` tapped: the banks, the buttons under them and the settings (a setting's row is its
/// label, then ": " and its value).
fn bank_row(f: &Fixture, label: &str) {
    let at = state(f).get_bank_list().iter().position(|r| row_is(&r.text, label)).unwrap_or_else(|| panic!("no {label} in {:?}", banks(f)));
    state(f).invoke_tapped_bank(at as i32);
}

/// Whether a banks-screen row's `text` is `label`: its whole text, or the part before ": " for a setting.
fn row_is(text: &str, label: &str) -> bool {
    text == label || text.split(": ").next() == Some(label)
}

/// The dial to the row `label` of the banks screen, and ENTER.
fn bank_walk(f: &mut Fixture, label: &str) {
    let rows = state(f).get_bank_list();
    let at = rows.iter().position(|r| r.cursor).unwrap_or(0) as i32;
    let to = rows.iter().position(|r| row_is(&r.text, label)).unwrap_or_else(|| panic!("no {label} in {:?}", banks(f))) as i32;
    shell::act(Action::Move { pane: None, by: to - at });
    shell::act(Action::Confirm(None));
}

// The banks screen (the setlist bar's Edit in editor mode): the banks are listed, the buttons under them add a bank, delete
// one (asked when it holds slots) and move it up and down, the name is typed on the keyboard, and the display settings change
// the one setting of the whole setlist; every change is saved as the whole document; EXIT leaves the screen.
#[test]
fn the_banks_screen_adds_deletes_reorders_names_and_sets_the_display() {
    let mut f = fixture("edit-banks");
    edit_on(&mut f);
    state(&f).invoke_tapped_stop(2);
    assert!(state(&f).get_banks(), "the banks screen is open");
    let listed = |f: &Fixture| banks(f).iter().filter(|r| r.2 == 0).map(|r| r.0.clone()).collect::<Vec<_>>();
    assert_eq!(listed(&f), ["Set 1", "Bank 2"], "the banks are listed");
    bank_row(&f, "Bank 2");
    assert!(banks(&f).iter().any(|r| r.0 == "Name: Bank 2"), "an unnamed bank's name is its number: {:?}", banks(&f));
    bank_row(&f, "Set 1");
    // Add a bank after the selected one (the first): it comes in at the second place, empty.
    bank_row(&f, "Add bank");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"].as_array().unwrap().len(), 3, "a bank was added");
    assert_eq!(sent["pages"][1]["slots"].as_array().unwrap().len(), 0, "the new bank is empty");
    assert_eq!(listed(&f), ["Set 1", "Bank 2", "Bank 3"]);
    // The new bank is empty: Delete removes it without asking.
    bank_row(&f, "Delete bank");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"].as_array().unwrap().len(), 2, "the empty bank is gone");
    assert!(!f.screen.ui.global::<NoticeState>().get_open(), "an empty bank is deleted without asking");
    // A bank with slots is asked about first.
    bank_row(&f, "Set 1");
    bank_row(&f, "Delete bank");
    assert!(f.screen.ui.global::<NoticeState>().get_open(), "a bank with slots is asked about");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"].as_array().unwrap().len(), 1, "the bank and its slots are gone");
    // Add two banks, then move the second one up and back down: the order in the document changes.
    bank_row(&f, "Add bank");
    saved(&mut f, "edit-banks-1");
    bank_row(&f, "Add bank");
    saved(&mut f, "edit-banks-1");
    assert_eq!(listed(&f).len(), 3, "two banks were added");
    // The selected bank (the last added, third) is named on the keyboard, then moved up, up again by ENTER (the cursor
    // stays on the button), and down.
    bank_row(&f, "Name");
    type_text(&f, "Encore");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"][2]["name"], "Encore", "the bank is named");
    bank_row(&f, "Move up");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"][1]["name"], "Encore", "the bank moved up");
    shell::act(Action::Confirm(None));
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"][0]["name"], "Encore", "and up again by ENTER");
    bank_row(&f, "Move down");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"][1]["name"], "Encore", "and down");
    // The display settings are one setting of the whole setlist: the mode, the columns and the rows.
    bank_row(&f, "Display");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["display"]["mode"], "scroll", "the display mode changed");
    // A press steps the columns and the rows up, from 8 back to 1.
    bank_row(&f, "Columns");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["display"]["columns"], 5, "the columns changed");
    bank_row(&f, "Rows");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["display"]["rows"], 4, "the rows changed");
    for want in [6, 7, 8, 1] {
        bank_row(&f, "Columns");
        assert_eq!(saved(&mut f, "edit-banks-1")["display"]["columns"], want, "a press steps up, from 8 back to 1");
    }
    // EXIT leaves the banks screen and stays in editor mode.
    shell::act(Action::Cancel(None));
    assert!(!state(&f).get_banks(), "the banks screen is left");
    assert!(state(&f).get_editing(), "and editor mode stays");
}

// The banks screen without touch: the dial moves over its rows and ENTER presses the one under it; the display setting is
// changed with the left and right arrows as well as by a press.
#[test]
fn the_banks_screen_is_reached_and_walked_without_touch() {
    let mut f = fixture("edit-banks-dial");
    edit_on(&mut f);
    shell::act(Action::Move { pane: Some(0), by: 1 }); // the setlist bar's cursor
    shell::act(Action::Move { pane: Some(0), by: 1 });
    shell::act(Action::Move { pane: Some(0), by: 1 }); // onto Edit, left of Previous
    shell::act(Action::Confirm(None));
    assert!(state(&f).get_banks(), "Edit opened the banks screen");
    // The dial down the rows to Add bank, and ENTER.
    bank_walk(&mut f, "Add bank");
    let sent = saved(&mut f, "edit-banks-dial-1");
    assert_eq!(sent["pages"].as_array().unwrap().len(), 3, "a bank was added");
    // Left and right change the display setting under the cursor (the dial onto it, no ENTER).
    let rows = state(&f).get_bank_list();
    let at = rows.iter().position(|r| r.cursor).unwrap() as i32;
    let to = rows.iter().position(|r| row_is(&r.text, "Columns")).unwrap() as i32;
    shell::act(Action::Move { pane: None, by: to - at });
    shell::act(Action::Arrow { dx: -1, dy: 0 });
    let sent = saved(&mut f, "edit-banks-dial-1");
    assert_eq!(sent["display"]["columns"], 3, "the columns changed with the arrow");
}

// Pictures (target/screens/setlist-edit-*.png): the editor bar with Copy, Color and Title, the color menu open, the title
// asked on the keyboard, and the banks screen, at 1280 x 720.
#[test]
fn pictures_of_the_setlist_editor() {
    let mut f = fixture("edit-pic");
    shell::set_text_on_screen(true);
    edit_on(&mut f);
    tap(&f, 1);
    for _ in 0..3 {
        f.screen.frame();
    }
    png(&f.screen, "setlist-edit-bar");
    button(&f, "Color");
    f.screen.frame();
    png(&f.screen, "setlist-edit-color");
    shell::act(Action::Cancel(None));
    button(&f, "Title");
    f.screen.frame();
    png(&f.screen, "setlist-edit-title");
    shell::act(Action::Cancel(None));
    state(&f).invoke_tapped_stop(2);
    for _ in 0..3 {
        f.screen.frame();
    }
    png(&f.screen, "setlist-edit-banks");
    shell::set_text_on_screen(false);
}
