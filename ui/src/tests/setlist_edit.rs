// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist's editor mode (issue #353): Edit on the top bar, the editor bar, a slot selected rather than opened,
//! the picker for an empty slot (the Library over the Setlist), Delete, Move and Copy (a taken target swaps, or is replaced after a question, also across
//! banks), Color and Title, and the banks screen with the display settings. Touch and panel moves both.

use super::setlist_bar::*;
use super::setlist_manage::*;
use super::*;
use super::library::{labels, tabs};
use super::library_fake::Library as Fake;
use crate::{LibraryState, NoticeState, PartState};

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
    // Add, Delete and Copy are icons, the words their accessible names; Move, the reordering, stays words (#962).
    assert_eq!(state(&f).get_editor().iter().map(|e| e.icon).collect::<Vec<_>>(), [1, 2, 0, 3, 0, 0, 0]);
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
    state(&f).invoke_tapped_slot(4);
    let mut e = library_fake();
    serve(&mut f, &mut e);
    let ui = f.screen.ui.clone_strong();
    assert_eq!((ui.get_screen(), title(&ui).as_str()), (13, "Setlist › Choose a Performance"));
    assert!(ui.global::<LibraryState>().get_popup(), "a panel over the Setlist");
    assert_eq!(tabs(&ui), ["Performances"], "no Sounds");
    assert_eq!(labels(&ui), ["Untitled", "Brass Corner", "Evening Strings", "Glass Choir"]);
    assert!(ui.global::<Bar>().get_actions().iter().all(|a| !["Audition", "Install..."].contains(&a.label.as_str())), "none of the Library's own actions");
    assert!(state(&f).get_editing() && slots(&f).len() == 5, "the Setlist is behind it as it was");
    // The search and the tags narrow it as in the Library.
    let side = |ui: &Shell| ui.global::<LibraryState>().get_side_rows().iter().map(|r| r.label.to_string()).collect::<Vec<_>>();
    assert!(side(&ui).iter().any(|l| l == "Favorites") && side(&ui).iter().any(|l| l == "A Friend's"), "{:?}", side(&ui));
    f.screen.frame(); // the sidebar's width is known once it is drawn
    serve(&mut f, &mut e);
    assert!(super::scroll::tap_side(&ui, "warm"), "the tags: {:?}", side(&ui));
    serve(&mut f, &mut e);
    assert_eq!(labels(&ui), ["Brass Corner", "Evening Strings"]);
    ui.global::<LibraryState>().invoke_search_tapped();
    type_text(&f, "brass");
    serve(&mut f, &mut e);
    assert_eq!(labels(&ui), ["Brass Corner"]);
    ui.global::<PartState>().invoke_tapped(0);
    assert_eq!(ui.get_screen(), 1, "back on the Setlist");
    let sent = saved(&mut f, "edit-add-1");
    assert_eq!((&sent["pages"][0]["slots"][4]["id"], &sent["pages"][0]["slots"][4]["name"]), (&json!("p4"), &json!("Brass Corner")), "that slot, not a new one");
    assert_eq!(sent["pages"][0]["slots"].as_array().unwrap().len(), 5);
    assert!(state(&f).get_editing() && slots(&f)[4].cursor, "still editing, the slot filled selected");
    // The Library's own list is not what the picker left: every kind, nothing chosen, no panel.
    shell::goto(shell::Screen::Library);
    serve(&mut f, &mut e);
    assert_eq!((tabs(&ui).len(), labels(&ui).len(), ui.global::<LibraryState>().get_popup()), (2, 4, false));
}

fn library_fake() -> Fake {
    let mut e = Fake::new(super::library::library());
    e.libraries = vec![("friend".into(), "A Friend's".into())];
    e
}

/// The Library's requests answered by the fake one until it asks no more.
fn serve(f: &mut Fixture, e: &mut Fake) {
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(120)) {
        let result = e.handle(r["method"].as_str().unwrap_or_default(), &r["params"]).unwrap_or_else(|_| json!({}));
        f.reply(&r, json!({"result": result}));
    }
}

/// An empty slot added to the bank shown and chosen: the picker open over the Setlist.
fn picking(f: &mut Fixture, id: &str) -> Fake {
    edit_on(f);
    button(f, "Add slot");
    saved(f, id);
    shell::act(Action::Confirm(None)); // the new slot has the cursor
    let mut e = library_fake();
    serve(f, &mut e);
    assert_eq!(f.screen.ui.get_screen(), 13);
    e
}

// The picker by the dial: a row, ENTER. The bank it was opened from is still shown though another plays; the Sounds tab the
// Library was on is there again after it.
#[test]
fn the_picker_by_the_dial_keeps_the_bank_and_the_librarys_tab() {
    let mut f = fixture("pick-dial");
    let ui = f.screen.ui.clone_strong();
    let mut e = library_fake();
    shell::goto(shell::Screen::Library);
    ui.global::<LibraryState>().invoke_show_page(1);
    serve(&mut f, &mut e);
    shell::goto(shell::Screen::Setlist);
    tap(&f, 0); // a slot of the first bank plays
    let load = f.engine.request();
    f.reply(&load, json!({"result": {}}));
    quiet(&mut f);
    state(&f).invoke_tapped_stop(3); // the second bank
    let mut e = picking(&mut f, "pick-dial-1");
    ui.global::<LibraryState>().invoke_show_page(1);
    serve(&mut f, &mut e);
    assert_eq!(labels(&ui).len(), 4, "still the Performances");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Move { pane: None, by: 2 });
    shell::act(Action::Confirm(None));
    let sent = saved(&mut f, "pick-dial-1");
    assert_eq!(sent["pages"][1]["slots"][4]["id"], "p1", "Evening Strings, in the second bank");
    assert!(stops(&f)[1].text.starts_with("Bank 2"), "{}", stops(&f)[1].text);
    shell::goto(shell::Screen::Library);
    serve(&mut f, &mut e);
    assert_eq!(title(&ui), "Library › Sounds", "the tab it was on before the picker");
}

// Back, EXIT and a touch beside the panel leave the picker with the slot empty and editor mode on; Home from it leaves editor
// mode, as Home from the Setlist does.
#[test]
fn the_picker_left_changes_nothing() {
    let mut f = fixture("pick-left");
    let ui = f.screen.ui.clone_strong();
    picking(&mut f, "pick-left-1");
    ui.global::<Bar>().invoke_back_tapped();
    let kept = |f: &mut Fixture, how: &str| {
        assert_eq!(f.screen.ui.get_screen(), 1, "{how}");
        assert!(state(f).get_editing() && slots(f)[4].empty, "{how}: still editing, the slot empty");
        asks_nothing(f, how);
    };
    kept(&mut f, "Back");
    let mut e = library_fake();
    tap(&f, 4);
    serve(&mut f, &mut e);
    shell::act(Action::Cancel(None));
    kept(&mut f, "EXIT");
    tap(&f, 4);
    serve(&mut f, &mut e);
    for _ in 0..3 {
        f.screen.frame();
    }
    touch(&f, 6., 400.);
    kept(&mut f, "a touch beside the panel");
    tap(&f, 4);
    serve(&mut f, &mut e);
    shell::goto(shell::Screen::Home);
    shell::goto(shell::Screen::Setlist);
    assert!(!state(&f).get_editing(), "gone Home from the picker: editor mode is over");
}

// The setlist read again while the picker is open (a reconnect, after another client's edit): the slot it was opened for is
// filled now, or gone, and is not written over; it is said.
#[test]
fn a_slot_changed_while_the_picker_is_open_is_left_alone() {
    for (name, per) in [("pick-filled", 5), ("pick-gone", 2)] {
        let mut f = fixture(name);
        let id = format!("{name}-1");
        let mut e = picking(&mut f, &id);
        shell::dispatch(crate::client::Event::Connected);
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(120)) {
            let result = match r["method"].as_str() {
                Some("library.query") if r["params"]["type"] == "oscairn.setlist" => json!({"items": [{"id": id, "name": "Night 1"}], "total": 1}),
                Some("setlists.get") => json!({"setlist": doc(&id, "Night 1", "list", 2, per)}),
                method => e.handle(method.unwrap_or_default(), &r["params"]).unwrap_or_else(|_| json!({})),
            };
            f.reply(&r, json!({"result": result}));
        }
        f.screen.ui.global::<PartState>().invoke_tapped(1);
        assert_eq!((f.screen.ui.get_screen(), slots(&f).len()), (1, per), "{name}");
        asks_nothing(&mut f, name);
        assert_eq!(f.screen.ui.global::<Bar>().get_notice(), "That slot was changed meanwhile.");
    }
}

// The panel is drawn over the Setlist: the setlist bar's box shows dimmed at the panel's side, and the panel stands clear of the
// edges on every side.
#[test]
fn the_picker_is_drawn_as_a_panel_over_the_setlist() {
    let mut f = fixture("pick-drawn");
    let look = |f: &mut Fixture| {
        for _ in 0..3 {
            f.screen.frame();
        }
        f.screen.pixels.clone()
    };
    let before = look(&mut f);
    picking(&mut f, "pick-drawn-1");
    let after = look(&mut f);
    let t = f.screen.ui.global::<crate::Theme>();
    let (w, top) = (f.screen.w, f.screen.ui.get_content_top());
    let at = |p: &[slint::Rgb8Pixel], x: f32, y: f32| p[y as usize * w + x as usize];
    let (margin, back) = (t.get_margin(), t.get_background());
    let back = slint::Rgb8Pixel { r: back.red(), g: back.green(), b: back.blue() };
    let bar = (margin + 4., top + margin + t.get_tall_row() / 2.); // the setlist bar's first box, left of the panel
    assert_ne!(at(&after, bar.0, bar.1), at(&after, 1., bar.1), "the Setlist's box shows beside the panel");
    assert_ne!(at(&after, bar.0, bar.1), at(&before, bar.0, bar.1), "dimmed");
    for (x, y) in [(w as f32 / 2., top + 2. * margin), (2. * margin, 400.), (w as f32 - 2. * margin - 1., 400.)] {
        assert_ne!(at(&after, x, y), back, "the panel's edge at {x}, {y}");
    }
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
    assert_eq!(title(&f.screen.ui), "Setlist › Choose a Performance");
}

// The picker is a large sub window (issue #356): a medium screen it takes whole, its title in the bar; a large one it is a
// panel over. Back closes it with the setlist as it was.
#[test]
fn the_picker_takes_a_medium_screen_and_is_a_panel_on_a_large_one() {
    let mut f = fixture("edit-picker-size");
    let mut e = picking(&mut f, "edit-picker-size-1");
    let open = |f: &Fixture| f.screen.ui.get_screen() == shell::Screen::Library as i32;
    for (scale, whole) in [(1.55, true), (1.0, false)] {
        f.screen.resize(1280, 720);
        f.screen.set_scale(scale);
        f.screen.frame();
        if !open(&f) {
            tap(&f, 4);
            serve(&mut f, &mut e);
        }
        assert_eq!(title(&f.screen.ui), "Setlist › Choose a Performance", "at {scale}");
        super::sub_windows::tap_beside(&mut f);
        assert_eq!(open(&f), whole, "at {scale}: a panel is closed by a tap beside it, a whole screen has no beside");
        if whole {
            f.screen.ui.global::<Bar>().invoke_back_tapped();
        }
        assert!(!open(&f) && state(&f).get_editing() && slots(&f).iter().filter(|s| s.empty).count() == 1, "closed, the editor as it was");
    }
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

/// The banks screen opened, and its view's size known.
fn banks_on(f: &mut Fixture) {
    edit_on(f);
    state(f).invoke_tapped_stop(2);
    for _ in 0..3 {
        f.screen.frame();
    }
    assert!(panel(f).get_open() && !panel(f).get_modal(), "the banks screen is open");
}

/// The banks listed.
fn banks(f: &Fixture) -> Vec<String> {
    panel(f).get_items().iter().map(|r| r.label.to_string()).collect()
}

// The banks screen (the setlist bar's Edit in editor mode): the banks are listed, the buttons under them add a bank, delete
// one (asked when it holds slots) and move it up and down, the name is typed on the keyboard, and the display settings change
// the one setting of the whole setlist; every change is saved as the whole document; EXIT leaves the screen.
#[test]
fn the_banks_screen_adds_deletes_reorders_names_and_sets_the_display() {
    let mut f = fixture("edit-banks");
    banks_on(&mut f);
    assert_eq!(banks(&f), ["Set 1", "Bank 2"], "the banks are listed");
    tap_line(&mut f, "Bank 2");
    assert_eq!(line(&f, "Name").1, "Bank 2", "an unnamed bank's name is its number");
    tap_line(&mut f, "Set 1");
    // Add a bank after the selected one (the first): it comes in at the second place, empty.
    tap_line(&mut f, "Add bank");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"].as_array().unwrap().len(), 3, "a bank was added");
    assert_eq!(sent["pages"][1]["slots"].as_array().unwrap().len(), 0, "the new bank is empty");
    assert_eq!(banks(&f), ["Set 1", "Bank 2", "Bank 3"]);
    // The new bank is empty: Delete removes it without asking.
    tap_line(&mut f, "Delete bank");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"].as_array().unwrap().len(), 2, "the empty bank is gone");
    assert!(!f.screen.ui.global::<NoticeState>().get_open(), "an empty bank is deleted without asking");
    // A bank with slots is asked about first.
    tap_line(&mut f, "Set 1");
    tap_line(&mut f, "Delete bank");
    assert!(f.screen.ui.global::<NoticeState>().get_open(), "a bank with slots is asked about");
    shell::act(Action::Cancel(None));
    asks_nothing(&mut f, "a bank delete canceled");
    tap_line(&mut f, "Delete bank");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Confirm(None));
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"].as_array().unwrap().len(), 1, "the bank and its slots are gone");
    assert!(["Delete bank", "Move up", "Move down"].iter().all(|l| !line(&f, l).2) && line(&f, "Add bank").2, "one bank: it stays where it is");
    tap_line(&mut f, "Delete bank");
    asks_nothing(&mut f, "the last bank's delete");
    // Add two banks, then move the second one up and back down: the order in the document changes.
    tap_line(&mut f, "Add bank");
    saved(&mut f, "edit-banks-1");
    tap_line(&mut f, "Add bank");
    saved(&mut f, "edit-banks-1");
    assert_eq!(banks(&f).len(), 3, "two banks were added");
    // The selected bank (the last added, third) is named on the keyboard, then moved up, up again by ENTER (the cursor
    // stays on the button), and down.
    tap_line(&mut f, "Name");
    type_text(&f, "Encore");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"][2]["name"], "Encore", "the bank is named");
    tap_line(&mut f, "Move up");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"][1]["name"], "Encore", "the bank moved up");
    shell::act(Action::Confirm(None));
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"][0]["name"], "Encore", "and up again by ENTER");
    tap_line(&mut f, "Move down");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["pages"][1]["name"], "Encore", "and down");
    // The display settings are one setting of the whole setlist: the mode, the columns and the rows.
    tap_line(&mut f, "Display");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["display"]["mode"], "scroll", "the display mode changed");
    // A press steps the columns and the rows up, from 8 back to 1.
    tap_line(&mut f, "Columns");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["display"]["columns"], 5, "the columns changed");
    tap_line(&mut f, "Rows");
    let sent = saved(&mut f, "edit-banks-1");
    assert_eq!(sent["display"]["rows"], 4, "the rows changed");
    for want in [6, 7, 8, 1] {
        tap_line(&mut f, "Columns");
        assert_eq!(saved(&mut f, "edit-banks-1")["display"]["columns"], want, "a press steps up, from 8 back to 1");
    }
    // EXIT leaves the banks screen and stays in editor mode.
    shell::act(Action::Cancel(None));
    assert!(!panel(&f).get_open(), "the banks screen is left");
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
    assert!(panel(&f).get_open() && !panel(&f).get_modal(), "Edit opened the banks screen");
    // The dial down the rows to Add bank, and ENTER.
    dial_line(&mut f, "Add bank");
    let sent = saved(&mut f, "edit-banks-dial-1");
    assert_eq!(sent["pages"].as_array().unwrap().len(), 3, "a bank was added");
    // Left and right change the display setting under the cursor (the dial onto it, no ENTER).
    while !line(&f, "Columns").3 {
        shell::act(Action::Move { pane: None, by: 1 });
    }
    shell::act(Action::Arrow { dx: -1, dy: 0 });
    let sent = saved(&mut f, "edit-banks-dial-1");
    assert_eq!(sent["display"]["columns"], 3, "the columns changed with the arrow");
}

// More banks than the screen shows (issue #353's "scrolling works with many banks"): the dial scrolls to the last with only the
// rows near the view made, the bar and a drag put the list anywhere, a tap there selects the bank under the finger, and the
// buttons and the settings keep their places.
#[test]
fn many_banks_scroll() {
    let mut f = on_setlist("edit-many", 1, "list", 40, 2);
    banks_on(&mut f);
    let p = panel(&f);
    let view = p.get_view();
    assert!(p.get_total() == 40 && view > 4000 && view < 40_000, "40 banks in a view of {view} thousandths");
    assert!(banks(&f).len() < 40 && lines(&f).iter().any(|l| l.0 == "Move down"));
    dial_line(&mut f, "Set 40");
    assert_eq!(panel(&f).get_offset(), 40_000 - view, "the last bank whole at the view's foot");
    assert_eq!((stops(&f)[1].text.as_str(), line(&f, "Move down").2), ("Set 40  40/40", false));
    // Selected again from a view half a row in, by a tap: the row under the finger.
    panel(&f).invoke_scrolled(10_500);
    assert_eq!((panel(&f).get_offset(), banks(&f)[0].as_str()), (10_500, "Set 11"));
    assert!(line(&f, "Add bank").3, "the cursor off the list with its row gone");
    f.screen.frame();
    let t = f.screen.ui.global::<crate::Theme>();
    let half = (t.get_touch() + t.get_gap()) / 2.;
    touch(&f, 60., f.screen.ui.get_content_top() + t.get_margin() + half + t.get_touch() / 2.);
    assert_eq!(stops(&f)[1].text, "Set 12  12/40", "the second row of the view");
    panel(&f).invoke_scrolled(1_000_000);
    assert_eq!(panel(&f).get_offset(), 40_000 - view, "past the end is the end");
    asks_nothing(&mut f, "choosing banks");
}

// EXIT goes one step at a time: the banks screen, an armed Move, editor mode, then the cursor; the screen stays until then.
#[test]
fn exit_leaves_one_step_at_a_time() {
    let mut f = fixture("edit-exit");
    edit_on(&mut f);
    tap(&f, 1);
    button(&f, "Move");
    state(&f).invoke_tapped_stop(2);
    let now = |f: &Fixture| (panel(f).get_open(), slots(f).iter().any(|s| s.armed), state(f).get_editing(), f.screen.ui.get_screen());
    assert_eq!(now(&f), (true, true, true, 1));
    for want in [(false, true, true, 1), (false, false, true, 1), (false, false, false, 1)] {
        shell::act(Action::Cancel(None));
        assert_eq!(now(&f), want);
    }
}

// Delete acts on the bank shown: the slot the cursor was on is left behind by a bank turn (issue #490), so with nothing
// selected in the bank shown it is off and does nothing.
#[test]
fn an_edit_acts_on_the_bank_shown_after_a_turn() {
    let mut f = fixture("edit-turn");
    edit_on(&mut f);
    tap(&f, 1);
    state(&f).invoke_tapped_stop(4); // Next: the second bank
    assert!(!editor(&f)[1].1, "Delete is off: {:?}", editor(&f));
    button(&f, "Delete");
    asks_nothing(&mut f, "Delete with the slot left in another bank");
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
    shell::act(Action::Cancel(None));
    for (scale, at) in [(1.0, "1x"), (1.55, "155")] {
        f.screen.set_scale(scale);
        state(&f).invoke_tapped_stop(0);
        for _ in 0..3 {
            f.screen.frame();
        }
        png(&f.screen, &format!("setlist-chooser-{at}"));
        shell::act(Action::Cancel(None));
        state(&f).invoke_tapped_stop(2);
        for _ in 0..3 {
            f.screen.frame();
        }
        png(&f.screen, &format!("setlist-banks-{at}"));
        shell::act(Action::Cancel(None));
    }
    f.screen.set_scale(1.0);
    button(&f, "Add slot");
    saved(&mut f, "edit-pic-1");
    tap(&f, 4);
    let mut e = library_fake();
    serve(&mut f, &mut e);
    for (scale, at) in [(1.0, "1x"), (1.55, "155")] {
        f.screen.set_scale(scale);
        for _ in 0..4 {
            f.screen.frame();
        }
        png(&f.screen, &format!("setlist-picker-{at}"));
    }
    shell::set_text_on_screen(false);
}

/// A finger down at (x, y), moved to (x, ty) and lifted there.
fn drag(f: &Fixture, x: f32, y: f32, ty: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let (window, button) = (f.screen.ui.window(), PointerEventButton::Left);
    window.dispatch_event(WindowEvent::PointerPressed { position: slint::LogicalPosition::new(x, y), button });
    for k in 1..=4 {
        window.dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y + (ty - y) * k as f32 / 4.) });
    }
    window.dispatch_event(WindowEvent::PointerReleased { position: slint::LogicalPosition::new(x, ty), button });
}

/// The middle of a list row's reorder control `k` (0 the first from the left of the row's controls, `n` of them) in row `row`.
fn tool_at(f: &Fixture, row: usize, k: usize, n: usize) -> (f32, f32) {
    let t = f.screen.ui.global::<crate::Theme>();
    let slot_row = t.get_touch() + 2. * t.get_margin();
    let y = f.screen.ui.get_content_top() + t.get_margin() + t.get_tall_row() + t.get_gap() + row as f32 * (slot_row + t.get_gap()) + slot_row / 2.;
    (W as f32 - t.get_margin() - (n - k) as f32 * t.get_touch() + t.get_touch() / 2., y)
}

// Editor mode's reorder controls (#962): a slot dragged by its grip onto another swaps with it, as Move does; Down and Up move it
// one place; a place outside the bank, an empty slot or a slot outside editor mode moves nothing. The profile's choice of
// controls is drawn: arrows only, or the grip only, put the others' places to the slot itself.
#[test]
fn a_slot_is_reordered_by_its_grip_and_its_arrows() {
    let mut f = fixture("edit-reorder");
    edit_on(&mut f);
    f.screen.frame();
    let (x, y0) = tool_at(&f, 0, 0, 3);
    drag(&f, x, y0, tool_at(&f, 2, 0, 3).1);
    let sent = saved(&mut f, "edit-reorder-1");
    assert_eq!(names_of(&sent, 0), [song(2), song(1), song(0), song(3)], "the grip's slot swapped with the one it was dropped on");
    f.screen.frame();
    let (x, y) = tool_at(&f, 0, 2, 3);
    touch(&f, x, y); // Down
    let sent = saved(&mut f, "edit-reorder-1");
    assert_eq!(names_of(&sent, 0)[..2], [song(1), song(2)], "Down: one place later");
    // Up on the first and Down on the last go nowhere; neither does a dragged slot dropped where it was or outside the list.
    state(&f).invoke_reordered(0, -1);
    state(&f).invoke_reordered(3, 4);
    drag(&f, tool_at(&f, 1, 0, 3).0, tool_at(&f, 1, 0, 3).1, tool_at(&f, 1, 0, 3).1);
    drag(&f, tool_at(&f, 1, 0, 3).0, tool_at(&f, 1, 0, 3).1, 2.);
    asks_nothing(&mut f, "a move off the bank's ends or outside the slots area");
    // Arrows only: the first control of the row is Up.
    f.screen.ui.global::<crate::Theme>().set_reorder(crate::ReorderControl::Arrows);
    f.screen.frame();
    let (x, y) = tool_at(&f, 1, 0, 2);
    touch(&f, x, y);
    let sent = saved(&mut f, "edit-reorder-1");
    assert_eq!(names_of(&sent, 0)[..2], [song(2), song(1)], "Up: one place earlier");
    // The grip only: where Up and Down were is the slot's own; a tap there selects it and moves nothing.
    f.screen.ui.global::<crate::Theme>().set_reorder(crate::ReorderControl::Drag);
    f.screen.frame();
    let (x, y) = tool_at(&f, 1, 0, 2);
    touch(&f, x, y);
    asks_nothing(&mut f, "no arrows with the grip only");
    let (x, y0) = tool_at(&f, 0, 0, 1);
    drag(&f, x, y0, tool_at(&f, 3, 0, 1).1);
    let sent = saved(&mut f, "edit-reorder-1");
    assert_eq!(names_of(&sent, 0), [song(3), song(1), song(0), song(2)]);
    // Outside editor mode a reorder moves nothing.
    button(&f, "Done");
    state(&f).invoke_reordered(0, 1);
    asks_nothing(&mut f, "a reorder outside editor mode");
}

// A finger held on a button shows the profile's press feedback (#963): the overlay (the default) and the tint change its pixels,
// none leaves them as they were; a release outside it presses nothing.
#[test]
fn a_held_button_shows_the_press_feedback_the_profile_asks_for() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let mut f = fixture("edit-press");
    edit_on(&mut f);
    f.screen.frame();
    let ui = f.screen.ui.clone_strong();
    let t = ui.global::<crate::Theme>();
    let (margin, n) = (t.get_margin(), state(&f).get_editor().row_count() as f32);
    let cell = (W as f32 - 2. * margin - (n - 1.) * margin) / n;
    // The editor bar's Add slot (the first stop, on with nothing selected): a fifth of the way in is the button's fill.
    let (x, y) = (margin + cell / 5., ui.get_content_bottom() - margin - t.get_tall_row() / 2.);
    let at = |s: &Screen| s.pixels[y as usize * W + x as usize];
    for (style, changes) in [(crate::TouchFeedback::Overlay, true), (crate::TouchFeedback::Tint, true), (crate::TouchFeedback::None, false)] {
        t.set_touch_feedback(style);
        // The pointer over it first: the hover is not the press.
        let window = ui.window();
        window.dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y) });
        f.screen.frame();
        let before = at(&f.screen);
        window.dispatch_event(WindowEvent::PointerPressed { position: slint::LogicalPosition::new(x, y), button: PointerEventButton::Left });
        f.screen.frame();
        let held = at(&f.screen);
        window.dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, 2.) });
        window.dispatch_event(WindowEvent::PointerReleased { position: slint::LogicalPosition::new(x, 2.), button: PointerEventButton::Left });
        f.screen.frame();
        assert_eq!(held != before, changes, "{style:?}: {before:?} held {held:?}");
        assert_eq!(at(&f.screen) == before, style == crate::TouchFeedback::None, "{style:?}: the hover gone once released");
    }
    asks_nothing(&mut f, "a press released outside the button");
}
