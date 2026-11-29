// SPDX-License-Identifier: AGPL-3.0-or-later
//! Scrolling is continuous, never by page (issue #269): every list and menu moves by the pixel, so the offset is any value from 0 to
//! the content less the view, the last row is always reachable with a partial row at an edge, the cursor row is kept whole by the
//! least scroll, a finger drags the content and the scroll bar's thumb, and a tap on the track moves by one view. Read at the
//! keyboard's 1280x720 at 1.55, the owner's report ("the scroll bar scrolls by page, I can't drag or click it to scroll
//! partially").

use super::bar::play_on_the_shell;
use super::library::rows;
use super::owner::{drag_bar, scene};
use super::*;
use crate::{Bar, MenuState, PartState};

/// The Library list's offset and view, in thousandths of a row.
fn offset(ui: &Shell) -> i32 {
    ui.global::<PartState>().get_first() * 1000 + ui.global::<PartState>().get_shift()
}

// A list whose content is not a whole number of views scrolls to show its last row whole at the foot: the offset reaches the content
// less the view exactly, where a page-wise list stopped at the last page's first row and showed only the rows past it.
#[test]
fn content_that_is_not_a_multiple_of_the_view_scrolls_to_show_the_last_row_whole_at_the_bottom() {
    let n = 23;
    let mut s = scene("scroll-end", n);
    let ui = s.ui();
    let view = ui.global::<PartState>().get_rows_view();
    assert!(n as i32 * 1000 > view && (n as i32 * 1000) % view != 0, "{n} rows are not a whole number of views of {view}");
    shell::act(Action::Move { pane: None, by: 1 });
    shell::act(Action::Move { pane: None, by: 100_000 });
    s.f.screen.frame();
    assert_eq!(offset(&ui), n as i32 * 1000 - view, "the last row's foot is the view's foot");
    let shown = rows(&ui);
    assert_eq!(shown.last().map(|r| r.label.to_string()), Some(format!("Bright Strings {:03}", n + 1)), "the last row is shown");
    assert!(shown.last().is_some_and(|r| r.cursor), "and has the cursor");
    assert!(ui.global::<PartState>().get_shift() > 0, "the row above the view's top is shown in part");
    // And the thumb is at the foot of its track.
    assert!((ui.get_thumb_y() + ui.get_thumb_h() - ui.get_track_h()).abs() < 0.01);
}

// The thumb drags: it follows the finger by the pixel, so dragging it to the middle of what can scroll shows the middle.
#[test]
fn dragging_the_thumb_to_the_middle_shows_the_middle() {
    let n = 61;
    let mut s = scene("scroll-thumb", n);
    let ui = s.ui();
    let view = ui.global::<PartState>().get_rows_view();
    let room = n as i32 * 1000 - view;
    let (track, thumb) = (ui.get_track_h(), ui.get_thumb_h());
    // Press inside the thumb at the top and carry it to where its middle is the track's middle.
    let (from, to) = (0.01, 0.01 + (track - thumb) / 2. / track);
    drag_bar(&mut s, from, to, 40);
    assert!((ui.get_thumb_y() - (track - thumb) / 2.).abs() < 1., "the thumb went as far as the finger: {}", ui.get_thumb_y());
    assert!((offset(&ui) - room / 2).abs() <= 2, "the middle of what can scroll: {} of {room}", offset(&ui));
    let middle_row = n / 2;
    let first = ui.global::<PartState>().get_first() as usize;
    assert!(first <= middle_row && middle_row < first + rows(&ui).len(), "the middle of the list is in view: row {middle_row} in {first}..{}", first + rows(&ui).len());
    assert!(rows(&ui).iter().all(|r| !r.cursor), "scrolling selects nothing");
}

// A tap on the track above or below the thumb moves the view by one view (the common platform behavior, the thumb not jumping to
// the tap).
#[test]
fn a_tap_on_the_track_moves_by_one_view() {
    let mut s = scene("scroll-track", 61);
    let ui = s.ui();
    let view = ui.global::<PartState>().get_rows_view();
    drag_bar(&mut s, 0.9, 0.9, 0);
    assert_eq!(offset(&ui), view, "one view on");
    drag_bar(&mut s, 0.9, 0.9, 0);
    assert_eq!(offset(&ui), 2 * view);
    let above = (ui.get_thumb_y() / 2.) / ui.get_track_h();
    drag_bar(&mut s, above, above, 0);
    assert_eq!(offset(&ui), view, "and one back, a tap above the thumb");
}

// The cursor one row past the foot scrolls by exactly that row's overflow, never a page.
#[test]
fn the_cursor_one_row_past_the_foot_scrolls_by_that_rows_overflow() {
    let mut s = scene("scroll-row", 40);
    let ui = s.ui();
    let view = ui.global::<PartState>().get_rows_view();
    let whole = view / 1000; // rows wholly in view from the top
    shell::act(Action::Move { pane: None, by: 1 }); // the cursor on row 0
    shell::act(Action::Move { pane: None, by: whole - 1 }); // on the last whole row
    s.f.screen.frame();
    assert_eq!(offset(&ui), 0, "the cursor's row is whole: the view stays");
    shell::act(Action::Move { pane: None, by: 1 }); // one row past
    s.f.screen.frame();
    assert_eq!(offset(&ui), (whole + 1) * 1000 - view, "scrolled by that row's overflow");
    assert!(offset(&ui) < 1000, "less than a row, not a page");
    let cursor = rows(&ui).iter().position(|r| r.cursor).expect("the cursor's row is shown") as i32 + ui.global::<PartState>().get_first();
    assert_eq!(cursor, whole, "on the row past the last whole one");
    // One more: one row's pitch on.
    shell::act(Action::Move { pane: None, by: 1 });
    s.f.screen.frame();
    assert_eq!(offset(&ui), (whole + 2) * 1000 - view);
    // And back up past the top by the same rule: the row's top at the view's top, nothing more.
    shell::act(Action::Move { pane: None, by: -whole });
    s.f.screen.frame();
    assert_eq!(offset(&ui), 1000, "the cursor's row (row 1) is at the top");
}

// The Playback page's Menu (More, with the actions Undo to Capture) holds more rows than a view at the keyboard's size: scrolled to
// the end it shows a partial list, Undo cut at the top and Capture whole at the bottom, not a page with Capture alone.
#[test]
fn the_playback_menu_scrolled_to_the_end_shows_undo_in_part_and_capture_whole() {
    let mut f = play_on_the_shell("scroll-menu", json!({"id": "p1", "name": "Grand", "unsaved": false}), play_graph());
    f.screen.resize(1280, 720);
    f.screen.set_scale(1.55);
    let ui = f.screen.ui.clone_strong();
    for _ in 0..3 {
        f.screen.frame();
    }
    assert!(ui.global::<Bar>().get_more(), "the keyboard's bar folds the actions into More");
    ui.global::<Bar>().invoke_more_tapped();
    for _ in 0..3 {
        f.screen.frame();
    }
    let ms = ui.global::<MenuState>();
    assert!(ms.get_open(), "More opened its menu");
    let labels = || ms.get_rows().iter().map(|r| r.label.to_string()).collect::<Vec<_>>();
    let (total, view) = (ms.get_total(), ms.get_rows_view());
    assert!(total * 1000 > view, "more actions than fit: {total} rows in a view of {view}");
    // Between the ends the view is anywhere: half a row down, Undo is cut at the top and Capture at the bottom.
    ms.invoke_scrolled(500);
    f.screen.frame();
    let ms = ui.global::<MenuState>();
    assert_eq!((ms.get_first(), ms.get_shift()), (0, 500), "half a row down");
    assert!(labels()[0].starts_with("Undo") && labels().last().map(String::as_str) == Some("Capture"), "Undo cut at the top, Capture at the bottom: {:?}", labels());
    // Scrolled to the end by the scroll bar's request: the last row's foot is the view's foot, so Undo is the row that left.
    ms.invoke_scrolled(total * 1000);
    f.screen.frame();
    let ms = ui.global::<MenuState>();
    assert_eq!(ms.get_first() * 1000 + ms.get_shift(), total * 1000 - view, "exactly the content less the view");
    assert!(labels()[0].starts_with("Redo") && !labels().iter().any(|l| l.starts_with("Undo")), "Undo is scrolled off the top: {:?}", labels());
    assert_eq!(labels().last().map(String::as_str), Some("Capture"), "Capture whole at the bottom");
    // And the dial to the last row that can be chosen keeps the cursor row whole.
    ms.invoke_scrolled(0);
    f.screen.frame();
    assert_eq!(ui.global::<MenuState>().get_shift(), 0);
}
