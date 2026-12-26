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
use crate::{Bar, LibraryState, MenuState, PartState, PartsState};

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
// the end its last row is whole at the bottom, not a page with that row alone.
#[test]
fn the_playback_menu_scrolls_by_parts_of_a_row_to_its_very_end() {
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
    // Between the ends the view is anywhere: half a row down, Undo is cut at the top and Record at the bottom (the menu ends
    // at the bar of what the knobs do, #473).
    ms.invoke_scrolled(500);
    f.screen.frame();
    let ms = ui.global::<MenuState>();
    assert_eq!((ms.get_first(), ms.get_shift()), (0, 500), "half a row down");
    assert!(labels()[0].starts_with("Undo") && labels().last().map(String::as_str) == Some("Record"), "Undo cut at the top, Record at the bottom: {:?}", labels());
    // Scrolled to the end by the scroll bar's request: the last row's foot is the view's foot, so Undo is the row that left.
    ms.invoke_scrolled(total * 1000);
    f.screen.frame();
    let ms = ui.global::<MenuState>();
    assert_eq!(ms.get_first() * 1000 + ms.get_shift(), total * 1000 - view, "exactly the content less the view");
    assert!(!labels().iter().any(|l| l.starts_with("Undo")), "Undo is scrolled off the top: {:?}", labels());
    assert_eq!(labels().last().map(String::as_str), Some("Reload fresh"), "the last row whole at the bottom");
    // And the dial to the last row that can be chosen keeps the cursor row whole.
    ms.invoke_scrolled(0);
    f.screen.frame();
    assert_eq!(ui.global::<MenuState>().get_shift(), 0);
}

/// Drags a finger up from `y` by more than the whole content, then down again as far, `offset` read after each.
fn there_and_back(ui: &Shell, x: f32, y: f32, far: f32, offset: &dyn Fn() -> i32) -> (i32, i32) {
    let steps = (far / 5.) as usize; // small moves, as a finger makes them: the rows change under it many times
    super::owner::finger_on(ui, (x, y), (x, y - far), steps);
    let up = offset();
    super::owner::finger_on(ui, (x, y), (x, y + far), steps);
    (up, offset())
}

// Every dialog scrolls under a finger wherever it is put down, to the very end and back: the menu and the
// notice at the keyboard's size, dragged from the view's top row, its middle and the row cut at its foot (the row
// under the finger leaves the view on the way, and the drag goes on). Nothing is chosen by it.
#[test]
fn a_finger_scrolls_the_menu_and_the_notice_from_any_row() {
    let (mut f, graph) = super::part_edit::long_chain("scroll-dialogs", 0);
    let ui = f.screen.ui.clone_strong();
    let t = ui.global::<crate::Theme>();
    let (margin, touch) = (t.get_margin(), t.get_touch());
    let (x, top) = (1280. / 1.55 / 2., ui.get_content_top());
    f.screen.resize(1280, 720);
    let bottom = ui.get_content_bottom(); // the dialogs end at the bar of what the knobs do
    super::part_edit::settle(&mut f, &graph);
    // The menu: "+ Add", Effect, thirty of them.
    let plugin = |i: usize| crate::scan::Plugin { id: format!("org.fx{i}"), name: format!("Effect {i}"), path: String::new(), vendor: String::new(), features: vec!["audio-effect".into()] };
    shell::plugins_found((0..30).map(plugin).collect());
    shell::act(Action::Move { pane: None, by: 100 });
    super::part_edit::settle(&mut f, &graph);
    shell::act(Action::Confirm(None));
    let ms = ui.global::<MenuState>();
    ms.invoke_tapped(0);
    super::part_edit::settle(&mut f, &graph);
    assert!(ms.get_open() && ms.get_total() == 30, "the effects are listed: {}", ms.get_total());
    let end = 30_000 - ms.get_rows_view();
    let foot = bottom - margin - t.get_small() - 2. * t.get_pad_tight() - 2. * t.get_gap();
    let head = top + margin + touch + t.get_gap();
    let mut stuck = Vec::new();
    // Started 950 thousandths down: a row is cut at each edge, one row more than a view that starts on a whole row has.
    for (at, y, from) in [("top", head + 10., 0), ("middle", (head + foot) / 2., 0), ("foot", foot - 3., 0), ("foot", foot - 3., 950)] {
        ms.invoke_scrolled(from);
        f.screen.frame();
        let went = there_and_back(&ui, x, y, 30. * touch * 1.5, &|| ms.get_first() * 1000 + ms.get_shift());
        if went != (end, 0) || !ms.get_open() {
            stuck.push(format!("menu from its {at} at {from}: {went:?} of {end}"));
        }
    }
    shell::act(Action::Cancel(None));
    shell::act(Action::Cancel(None));
    assert!(!ms.get_open());

    // The notice, its long message above its choices.
    shell::ask("Open?", &"This plugin was made by a source the library does not know. ".repeat(16), &["Open", "Open once", "Not now", "Never", "Cancel"]);
    f.screen.frame();
    f.screen.frame();
    let ns = ui.global::<crate::NoticeState>();
    let end = (ns.get_lead() + ns.get_total()) * 1000 - ns.get_rows_view();
    assert!(end > 1000, "taller than its view by {end}");
    for (at, y) in [("message", top + margin + 2. * touch), ("foot", bottom - margin - t.get_pad() - 16.)] {
        for from in [0, end] {
            ns.invoke_scrolled(from);
            f.screen.frame();
            let went = there_and_back(&ui, x, y, 30. * touch, &|| ns.get_first() * 1000 + ns.get_shift());
            if went != (end, 0) || !ns.get_open() {
                stuck.push(format!("notice from its {at} at {from}: {went:?} of {end}"));
            }
        }
    }
    shell::act(Action::Cancel(None));
    assert!(!ns.get_open());
    assert!(stuck.is_empty(), "{stuck:#?}");
}

// The shared list (a part's Plays from and Outputs, the sound chooser, the Library, Settings) the same way: a drag from
// the row cut at its foot goes to the end and back, though a view that starts on a whole row has one row fewer.
#[test]
fn a_finger_scrolls_the_shared_list_from_the_row_cut_at_its_foot() {
    let n = 40;
    let mut s = scene("scroll-foot", n);
    let ui = s.ui();
    s.f.screen.resize(1280, 704); // a view that ends well inside a row
    s.f.screen.frame();
    s.f.screen.frame();
    let t = ui.global::<crate::Theme>();
    let ps = ui.global::<PartState>();
    let view = ps.get_rows_view();
    let end = n as i32 * 1000 - view;
    let made = |from: i32| {
        ps.invoke_scrolled(from);
        rows(&ui).len()
    };
    assert!((300..700).contains(&(view % 1000)), "a view of {view}");
    assert_eq!(made(950), made(0) + 1, "one row more, in a view of {view}");
    ps.invoke_scrolled(950);
    s.f.screen.frame();
    let x = ui.get_list_x() + ui.get_lane_x() - 200.;
    let y = ui.get_list_y() + t.get_margin() + ui.get_track_h() - 3.;
    let went = there_and_back(&ui, x, y, n as f32 * t.get_list_row() * 1.5, &|| offset(&ui));
    assert_eq!(went, (end, 0), "to the end ({end}) and back");
    assert!(rows(&ui).iter().all(|r| !r.cursor), "nothing chosen");
}

// A plugin's dropdown under a finger: the page's own drag drives the offset it asks for (the clamping and the cursor are
// tests/grid.rs `the_dropdown_list_scrolls_when_longer_than_a_view`), to the end and back; a tap still chooses.
#[test]
fn a_finger_scrolls_a_dropdown() {
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    ui.set_screen(7);
    let g = ui.global::<crate::GridState>();
    let n = 40;
    g.set_list(slint::ModelRc::new(slint::VecModel::from((0..n).map(|i| slint::SharedString::from(format!("Wave {i}"))).collect::<Vec<_>>())));
    let weak = ui.as_weak();
    g.on_list_scrolled(move |to| weak.unwrap().global::<crate::GridState>().set_list_offset(to));
    let chosen = std::rc::Rc::new(std::cell::Cell::new(None));
    let c = chosen.clone();
    g.on_choose(move |k| c.set(Some(k)));
    g.set_list_open(true);
    s.frame();
    s.frame();
    let end = n * 1000 - g.get_list_view();
    assert!(end > 1000, "longer than its view by {end}");
    let t = ui.global::<crate::Theme>();
    let (w, h) = (ui.window().size().width as f32, ui.window().size().height as f32);
    let went = there_and_back(&ui, w / 2., h / 2., n as f32 * t.get_touch() * 1.5, &|| g.get_list_offset());
    assert_eq!((went, chosen.get()), ((end, 0), None), "to the end and back, nothing chosen");
    super::owner::finger_on(&ui, (w / 2., h / 2.), (w / 2., h / 2.), 0);
    assert!(chosen.get().is_some_and(|k| k > 0), "a tap chooses: {:?}", chosen.get());
}

/// Where the sidebar's entry `label` is in its view, the middle of the part that shows; none when it is not in view.
pub(crate) fn side_place(ui: &Shell, label: &str) -> Option<(f32, f32)> {
    let lib = ui.global::<LibraryState>();
    let at = lib.get_side_rows().iter().position(|r| r.label == label)?;
    let g = lib.get_side_geo().row_data(at)?;
    Some((g.x + g.w / 2., (g.y.max(0.) + (g.y + g.h).min(lib.get_side_height())) / 2.))
}

/// A tap on the sidebar's entry `label`; false when it is not in view.
pub(crate) fn tap_side(ui: &Shell, label: &str) -> bool {
    side_place(ui, label).map(|(x, y)| ui.global::<LibraryState>().invoke_side_tapped_at(x, y)).is_some()
}

// The Setlist's slots as rows and as tiles (issue #838): the row cut at the foot is let go of the model when the view starts on
// a whole row, which ended the drag that began on it.
#[test]
fn a_finger_scrolls_the_setlist_from_the_row_cut_at_its_foot() {
    for (mode, n) in [("list", 40), ("grid", 100)] {
        let mut f = super::setlist_bar::on_setlist(&format!("scroll-setlist-{mode}"), 1, mode, 1, n);
        f.screen.resize(1280, 690);
        f.screen.frame();
        f.screen.frame();
        let ui = f.screen.ui.clone_strong();
        let t = ui.global::<crate::Theme>();
        let s = ui.global::<crate::SetlistState>();
        let made = |from: i32| {
            s.invoke_scrolled(from);
            s.get_slots().row_count()
        };
        let whole = made(0);
        assert!(made(950) > whole, "{mode}: a row more in a view of {}", s.get_rows_view());
        let across = if s.get_grid() { s.get_columns() } else { 1 };
        let end = (n as i32 + across - 1) / across * 1000 - s.get_rows_view();
        s.invoke_scrolled(950);
        f.screen.frame();
        let (w, h) = (1280. / ui.window().scale_factor(), ui.get_content_bottom());
        let y = h - t.get_margin() - t.invoke_footer(true) - t.get_gap() - 3.; // the slots' foot, over the count line
        let went = there_and_back(&ui, w / 3., y, end as f32 / 1000. * h, &|| s.get_offset());
        assert_eq!(went, (end, 0), "{mode}: to the end and back");
        assert_eq!(made(0), whole, "{mode}: the rows kept go once the finger is off");
    }
}

// The Parts list the same way (issue #838), its shared buses' heading passing under the finger.
#[test]
fn a_finger_scrolls_the_parts_list_from_the_row_cut_at_its_foot() {
    let mut graph = super::parts::parts_graph();
    let part = graph["parts"][0].clone();
    for i in 0..30 {
        let mut p = part.clone();
        p["id"] = json!(100 + i);
        graph["parts"].as_array_mut().unwrap().insert(0, p);
    }
    let mut f = play_on_the_shell("scroll-parts", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph);
    let ui = f.screen.ui.clone_strong();
    ui.global::<Bar>().invoke_action(5);
    f.screen.frame();
    f.screen.frame();
    assert_eq!(ui.get_screen(), 9, "the Parts list");
    let s = ui.global::<PartsState>();
    let pitch = s.get_row_pitch();
    let made = |from: f32| {
        s.invoke_scrolled((from * 1000.) as i32);
        s.get_rows().row_count()
    };
    // Where the view starts for one row more than it has from a whole row's top.
    let from = (1..pitch as i32).rev().map(|o| o as f32).find(|&o| made(o) > made(0.)).expect("a place that shows a row more");
    made(from);
    f.screen.frame();
    let t = ui.global::<crate::Theme>();
    let end = s.get_total() as f32 - s.get_area_height();
    let y = ui.get_content_top() + t.get_margin() + t.get_small() + t.get_pad_narrow() + t.get_gap() + s.get_area_height() - 2.;
    let went = there_and_back(&ui, t.get_margin() + 60., y, end * 1.5, &|| s.get_offset());
    assert!((went.0 as f32 - end * 1000.).abs() <= 1000. && went.1 == 0, "to the end ({end}) and back: {went:?}");
    assert_eq!(ui.get_screen(), 9, "nothing opened");
}

// The Library's sidebar from the entry cut at its foot, as lines and as bubbles, headings and all (issue #838); a tap still
// chooses, and one between two bubbles does not.
#[test]
fn a_finger_scrolls_the_sidebar_from_the_entry_cut_at_its_foot() {
    let mut s = scene("scroll-side", 0);
    let names: Vec<String> = (0..90).map(|i| format!("tag{i:03}")).collect();
    let tags: Vec<&str> = names.iter().map(String::as_str).collect();
    s.e.items = vec![super::library_fake::stored("performance", "p0", "Tagful").tags(&tags)];
    shell::goto(shell::Screen::Home);
    shell::goto(shell::Screen::Library);
    s.serve();
    s.f.screen.resize(1280, 690);
    let ui = s.ui();
    let t = ui.global::<crate::Theme>();
    let lib = ui.global::<LibraryState>();
    for bubbles in [false, true] {
        if bubbles {
            lib.invoke_view_toggled();
        }
        s.f.screen.frame();
        s.f.screen.frame();
        assert_eq!(lib.get_bubbles(), bubbles);
        let (view, x) = (lib.get_side_height(), t.get_margin() + 20.);
        let end = lib.get_side_total() as f32 - view;
        let top = ui.get_list_y() + t.get_margin();
        for from in [0, 30_000] {
            lib.invoke_side_scrolled(from);
            s.f.screen.frame();
            let went = there_and_back(&ui, x, top + view - 2., end * 1.3, &|| lib.get_side_offset());
            assert!((went.0 as f32 - end * 1000.).abs() <= 1000. && went.1 == 0, "bubbles {bubbles} from {from}: to the end ({end}) and back: {went:?}");
        }
        let on = |ui: &Shell| ui.global::<LibraryState>().get_side_rows().iter().filter(|r| r.on).map(|r| r.label.to_string()).collect::<Vec<_>>();
        let was = on(&ui);
        let g = lib.get_side_geo().row_data(0).unwrap();
        let tap = |x: f32, y: f32| super::owner::finger_on(&ui, (t.get_margin() + x, top + y), (t.get_margin() + x, top + y), 0);
        if bubbles {
            tap(g.x + g.w + t.get_gap() / 2., g.y + g.h / 2.);
            assert_eq!(on(&ui), was, "between two bubbles is none");
        }
        tap(g.x + g.w / 2., g.y + g.h / 2.);
        assert_ne!(on(&ui), was, "bubbles {bubbles}: a tap chooses");
        s.serve();
        tap(g.x + g.w / 2., g.y + g.h / 2.); // off again: a filter leaves the tags out
        s.serve();
        assert_eq!(on(&ui), was);
    }
}

/// Where a finger put down over one row and the space after it, a pixel at a time from `y`, drags nothing: `go` puts the view at
/// its top, `offset` reads it.
fn dead_places(ui: &Shell, x: f32, y: f32, pitch: f32, go: &dyn Fn(), offset: &dyn Fn() -> i32) -> Vec<i32> {
    (0..pitch.ceil() as i32)
        .filter(|&d| {
            go();
            super::owner::finger_on(ui, (x, y + d as f32), (x, y + d as f32 - 60.), 12);
            offset() == 0
        })
        .collect()
}

// A finger put down between two rows drags the list as one on a row does, in every dialog and the shared list (#269); a tap there
// chooses nothing and leaves the dialog open.
#[test]
fn a_finger_between_two_rows_scrolls_too() {
    let mut dead = Vec::new();
    let mut note = |what: &str, places: Vec<i32>| {
        if !places.is_empty() {
            dead.push(format!("{what}: {places:?}"));
        }
    };
    let middle = |ui: &Shell| ui.window().size().width as f32 / ui.window().scale_factor() / 2.;
    let mut s = scene("scroll-gaps", 40);
    let ui = s.ui();
    let t = ui.global::<crate::Theme>();
    let (gap, touch) = (t.get_gap(), t.get_touch());
    assert!(gap > 2., "the theme's rows have a space between them");
    let ps = ui.global::<PartState>();
    note("the shared list", dead_places(&ui, ui.get_list_x() + 200., ui.get_list_y() + t.get_margin() + 20., t.get_list_row() + gap, &|| ps.invoke_scrolled(0), &|| offset(&ui)));

    // A question with more choices than the window holds.
    shell::ask("Open?", "", &["Open"; 40]);
    s.f.screen.frame();
    s.f.screen.frame();
    let ns = ui.global::<crate::NoticeState>();
    assert!(ns.get_open() && ns.get_total() * 1000 > ns.get_rows_view(), "longer than its view");
    note("the notice", dead_places(&ui, middle(&ui), 250., touch + gap, &|| ns.invoke_scrolled(0), &|| ns.get_first() * 1000 + ns.get_shift()));
    assert!(ns.get_open(), "nothing was chosen");
    shell::act(Action::Cancel(None));

    // The menu: the effects a chain can be given.
    let (mut f, graph) = super::part_edit::long_chain("scroll-gaps-menu", 0);
    let ui = f.screen.ui.clone_strong();
    super::part_edit::settle(&mut f, &graph);
    let plugin = |i: usize| crate::scan::Plugin { id: format!("org.fx{i}"), name: format!("Effect {i}"), path: String::new(), vendor: String::new(), features: vec!["audio-effect".into()] };
    shell::plugins_found((0..30).map(plugin).collect());
    shell::act(Action::Move { pane: None, by: 100 });
    super::part_edit::settle(&mut f, &graph);
    shell::act(Action::Confirm(None));
    let ms = ui.global::<MenuState>();
    ms.invoke_tapped(0);
    super::part_edit::settle(&mut f, &graph);
    assert_eq!(ms.get_total(), 30);
    note("the menu", dead_places(&ui, middle(&ui), 250., touch + gap, &|| ms.invoke_scrolled(0), &|| ms.get_first() * 1000 + ms.get_shift()));
    assert!(ms.get_open(), "nothing was chosen");
    shell::act(Action::Cancel(None));

    // A plugin's dropdown.
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    ui.set_screen(7);
    let g = ui.global::<crate::GridState>();
    g.set_list(slint::ModelRc::new(slint::VecModel::from(vec![slint::SharedString::from("Wave"); 40])));
    let weak = ui.as_weak();
    g.on_list_scrolled(move |to| weak.unwrap().global::<crate::GridState>().set_list_offset(to));
    g.set_list_open(true);
    s.frame();
    s.frame();
    note("a dropdown", dead_places(&ui, middle(&ui), 250., touch + gap, &|| g.set_list_offset(0), &|| g.get_list_offset()));

    // The Setlist's panel: its choice of setlists.
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    ui.set_screen(1);
    let p = ui.global::<crate::SetlistPanelState>();
    p.set_items(slint::ModelRc::new(slint::VecModel::from(vec![crate::SettingData { label: "Friday".into(), ..Default::default() }; 40])));
    p.set_total(40);
    let weak = ui.as_weak();
    p.on_scrolled(move |to| weak.unwrap().global::<crate::SetlistPanelState>().set_offset(to));
    p.set_open(true);
    s.frame();
    s.frame();
    note("the Setlist's panel", dead_places(&ui, middle(&ui) / 3., 250., touch + gap, &|| p.set_offset(0), &|| p.get_offset()));
    assert!(dead.is_empty(), "no drag from these places, in pixels from the first: {dead:#?}");
}

/// Where across the window (a place each unit) a finger put down at `y` and drawn down takes the scroll bar of a list at its top: a
/// drag down on the rows leaves it there, one on the thumb, or a tap on the track under it, moves it on.
fn takes_the_bar(ui: &Shell, y: f32, go: &dyn Fn(), offset: &dyn Fn() -> i32) -> Vec<i32> {
    let wide = (ui.window().size().width as f32 / ui.window().scale_factor()).round() as i32;
    (0..wide)
        .filter(|&x| {
            go();
            super::owner::finger_on(ui, (x as f32 + 0.5, y), (x as f32 + 0.5, y + 40.), 8);
            offset() > 0
        })
        .collect()
}

// A scroll bar is taken from its left edge, as drawn, to the end of the space at its right, and never from the rows at its left
// (#922): the Library's sidebar (lines and bubbles) and list, Play's controls, a plugin's page, the menu and the notice.
#[test]
fn a_scroll_bar_takes_the_touches_on_it_and_right_of_it_and_none_left_of_it() {
    // The units whose middle is in the bar's lane, from `left`, or the `reach` after it.
    let span = |left: f32, wide: f32| (0..2000).filter(|&x| (left..left + wide).contains(&(x as f32 + 0.5))).collect::<Vec<i32>>();
    let mut s = scene("scroll-touch", 40);
    let names: Vec<String> = (0..90).map(|i| format!("tag{i:03}")).collect();
    s.e.items[0].tags = names;
    shell::goto(shell::Screen::Home);
    shell::goto(shell::Screen::Library);
    s.serve();
    let ui = s.ui();
    let t = ui.global::<crate::Theme>();
    let (lane, margin) = (t.get_scroll_lane(), t.get_margin());
    let lib = ui.global::<LibraryState>();
    let top = ui.get_list_y() + margin;
    for bubbles in [false, true] {
        if bubbles {
            lib.invoke_view_toggled();
        }
        s.f.screen.frame();
        s.f.screen.frame();
        let taken = takes_the_bar(&ui, top + 10., &|| lib.invoke_side_scrolled(0), &|| lib.get_side_offset());
        // The entries' own width, the gap after them, then the bar.
        assert_eq!(taken, span(margin + lib.get_side_room() + t.get_scroll_gap(), lane + margin), "the sidebar, bubbles {bubbles}");
    }
    let ps = ui.global::<PartState>();
    let taken = takes_the_bar(&ui, top + 10., &|| ps.invoke_scrolled(0), &|| offset(&ui));
    assert_eq!(taken, span(ui.get_list_x() + ui.get_lane_x(), lane + margin), "the shared list");
    drop(s);

    // Play's controls alone: more cells than fit.
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    let t = ui.global::<crate::Theme>();
    let (lane, margin) = (t.get_scroll_lane(), t.get_margin());
    ui.set_screen(3);
    let p = ui.global::<crate::PlayState>();
    p.set_panel(1);
    p.set_cells(slint::ModelRc::new(slint::VecModel::from(vec![crate::ControlCell::default(); 200])));
    let weak = ui.as_weak();
    p.on_panel_scrolled(move |to| weak.unwrap().global::<crate::PlayState>().set_panel_offset(to));
    s.frame();
    s.frame();
    let l = p.get_layout();
    let taken = takes_the_bar(&ui, 400., &|| p.set_panel_offset(0), &|| p.get_panel_offset());
    assert_eq!(taken, span(l.panel_x + l.panel_width - lane, lane + margin), "Play's controls");

    // A plugin's page taller than its view.
    ui.set_screen(7);
    let g = ui.global::<crate::GridState>();
    g.set_content(3000.);
    let weak = ui.as_weak();
    g.on_scroll_tiles(move |to| weak.unwrap().global::<crate::GridState>().set_scroll(to as f32 / 1000.));
    s.frame();
    s.frame();
    let taken = takes_the_bar(&ui, 300., &|| g.set_scroll(0.), &|| g.get_scroll() as i32);
    assert_eq!(taken, span(ui.window().size().width as f32 / ui.window().scale_factor() - margin - lane, lane + margin), "a plugin's page");

    // The menu and the notice: as wide as the bar and the padding right of it, so inside their frame.
    let mut menu = crate::menu::Menu::open(&ui, "M", (0..40).map(|i| crate::menu::Item::choice(format!("Choice {i}"), i)).collect());
    s.frame();
    s.frame();
    menu.show();
    let ms = ui.global::<MenuState>();
    let weak = ui.as_weak();
    ms.on_scrolled(move |to| weak.unwrap().global::<MenuState>().set_shift(to));
    let taken = takes_the_bar(&ui, 300., &|| ms.set_shift(0), &|| ms.get_shift());
    assert_eq!((taken.len() as f32, *taken.last().unwrap() as usize), (lane + t.get_pad_tight(), taken[0] as usize + taken.len() - 1), "the menu");
    ms.set_open(false);
    crate::notice::Notice::open(&ui, "Many", "A message.", &["A choice"; 40]);
    s.frame();
    s.frame();
    let ns = ui.global::<crate::NoticeState>();
    let weak = ui.as_weak();
    ns.on_scrolled(move |to| weak.unwrap().global::<crate::NoticeState>().set_shift(to));
    let taken = takes_the_bar(&ui, 300., &|| ns.set_shift(0), &|| ns.get_shift());
    assert_eq!((taken.len() as f32, *taken.last().unwrap() as usize), (lane + t.get_pad(), taken[0] as usize + taken.len() - 1), "the notice");
}
