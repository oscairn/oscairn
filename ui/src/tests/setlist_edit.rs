// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist's editor mode (issue #353, first slice): Edit on the top bar, the editor bar, a slot selected rather than opened,
//! the picker for an empty slot, Delete and Move (a taken target swaps, also across banks). Touch and panel moves both.

use super::setlist_bar::*;
use super::setlist_manage::*;
use super::*;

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
    assert_eq!(editor(&f).iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["Add slot", "Delete", "Move", "Done"]);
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
    state(&f).invoke_tapped_stop(3);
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
