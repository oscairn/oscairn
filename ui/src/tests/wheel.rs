// SPDX-License-Identifier: AGPL-3.0-or-later
//! A mouse wheel and a trackpad's two-finger scroll move every custom list (#989), as a finger drag of the same length does:
//! Slint gives both as a scroll event in pixels (a trackpad's small smooth steps, a wheel's larger ticks), over the rows or
//! between them, held to the list's ends; a finger drag still scrolls and still chooses nothing.

use super::bar::play_on_the_shell;
use super::library::{labels, rows};
use super::owner::scene;
use super::*;
use crate::{Bar, LibraryState, MenuState, PartState, PartsState};
use slint::platform::WindowEvent;

/// A trackpad's smooth step down (pixels), and a wheel's tick up.
const PAD: f32 = -7.;
const TICK: f32 = 60.;

/// Scroll events of `dy` at `at` until the view stops moving (held at an end), with the offsets they gave, first the one before.
fn wheel(ui: &Shell, at: (f32, f32), dy: f32, offset: &dyn Fn() -> i32) -> Vec<i32> {
    let mut seen = vec![offset()];
    for _ in 0..5000 {
        ui.window().dispatch_event(WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(at.0, at.1), delta_x: 0., delta_y: dy });
        let now = offset();
        if now == *seen.last().unwrap() {
            return seen;
        }
        seen.push(now);
    }
    panic!("the view never stopped: {:?}", &seen[seen.len() - 3..]);
}

/// Down by the trackpad to the end, then up by the wheel to the top: where each stopped, every step taken in its direction.
fn down_and_up(ui: &Shell, at: (f32, f32), offset: &dyn Fn() -> i32) -> (i32, i32) {
    let down = wheel(ui, at, PAD, offset);
    assert!(down.len() > 2 && down.windows(2).all(|w| w[1] > w[0]), "the trackpad scrolls down step by step: {down:?}");
    let up = wheel(ui, at, TICK, offset);
    assert!(up.len() > 1 && up.windows(2).all(|w| w[1] < w[0]), "the wheel scrolls up: {up:?}");
    (*down.last().unwrap(), *up.last().unwrap())
}

/// The Library list's offset, in thousandths of a row.
fn offset(ui: &Shell) -> i32 {
    ui.global::<PartState>().get_first() * 1000 + ui.global::<PartState>().get_shift()
}

// The file chooser (the Library's Install... then File): a trackpad step moves it by exactly its pixels, it goes to the last row
// and stops there, the wheel brings it back to the top and stops there, and a finger drag still scrolls it and opens nothing.
#[test]
fn the_file_chooser_scrolls_by_trackpad_and_wheel() {
    let dir = super::library_install::folder("wheel-files");
    for i in 0..60 {
        std::fs::write(dir.join(format!("pack {i:02}.olib")), b"x").unwrap();
    }
    let mut s = scene("wheel-files", 0);
    shell::library_files_dir(dir.clone());
    shell::goto(shell::Screen::Library);
    s.serve();
    super::library_shots::bar_do(&mut s, "Install");
    super::library_shots::tap_menu(&mut s, "File");
    s.f.screen.frame();
    s.f.screen.frame();
    let ui = s.ui();
    assert_eq!(rows(&ui)[0].label.as_str(), "\u{2039} Up", "the file chooser is open");
    let t = ui.global::<crate::Theme>();
    let ps = ui.global::<PartState>();
    let end = ps.get_total() * 1000 - ps.get_rows_view();
    assert!(end > 10_000, "longer than its view by {end}");
    let at = (ui.get_list_x() + ui.get_lane_x() - 200., ui.get_list_y() + t.get_margin() + ui.get_track_h() / 2.);
    let down = wheel(&ui, at, PAD, &|| offset(&ui));
    assert!(down[1] > 0 && down[2] == 2 * down[1], "each trackpad step moves as far: {:?}", &down[..3]);
    assert_eq!(*down.last().unwrap(), end, "held at the last row");
    let up = wheel(&ui, at, TICK, &|| offset(&ui));
    // The rows' pitch from the trackpad's step: a wheel tick moves by its own pixels at that pitch.
    let pitch = -PAD / down[1] as f32 * 1000.;
    assert!(((end - up[1]) as f32 - TICK / pitch * 1000.).abs() <= 10., "one wheel tick is its pixels: {} at a pitch of {pitch}", end - up[1]);
    assert_eq!(*up.last().unwrap(), 0, "held at the top");
    // A finger still drags it, and chooses nothing.
    super::owner::finger_on(&ui, at, (at.0, at.1 - 150.), 30);
    assert!(offset(&ui) > 2000, "a finger drag scrolls: {}", offset(&ui));
    s.serve();
    assert!(labels(&ui).iter().all(|l| l.starts_with("pack ") || l == "\u{2039} Up"), "still the chooser, nothing chosen: {:?}", labels(&ui));
    let _ = std::fs::remove_dir_all(&dir);
}

// The menu (the Setlist's file chooser is one) and the notice, over a row and over the message.
#[test]
fn the_menu_and_the_notice_scroll_by_trackpad_and_wheel() {
    let (mut f, graph) = super::part_edit::long_chain("wheel-dialogs", 0);
    let ui = f.screen.ui.clone_strong();
    let t = ui.global::<crate::Theme>();
    f.screen.resize(1280, 720);
    let (x, top, bottom) = (1280. / 1.55 / 2., ui.get_content_top(), ui.get_content_bottom());
    super::part_edit::settle(&mut f, &graph);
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
    let went = down_and_up(&ui, (x, (top + bottom) / 2.), &|| ms.get_first() * 1000 + ms.get_shift());
    assert_eq!(went, (end, 0), "the menu to its end and back");
    assert!(ms.get_open(), "nothing chosen");
    shell::act(Action::Cancel(None));
    shell::act(Action::Cancel(None));

    shell::ask("Open?", &"This plugin was made by a source the library does not know. ".repeat(16), &["Open", "Open once", "Not now", "Never", "Cancel"]);
    f.screen.frame();
    f.screen.frame();
    let ns = ui.global::<crate::NoticeState>();
    let end = (ns.get_lead() + ns.get_total()) * 1000 - ns.get_rows_view();
    assert!(end > 1000, "taller than its view by {end}");
    let went = down_and_up(&ui, (x, top + t.get_margin() + 2. * t.get_touch()), &|| ns.get_first() * 1000 + ns.get_shift());
    assert_eq!(went, (end, 0), "the notice to its end and back");
    assert!(ns.get_open());
    shell::act(Action::Cancel(None));
}

// A plugin's dropdown, over its values.
#[test]
fn a_dropdown_scrolls_by_trackpad_and_wheel() {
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
    let (w, h) = (ui.window().size().width as f32, ui.window().size().height as f32);
    assert_eq!(down_and_up(&ui, (w / 2., h / 2.), &|| g.get_list_offset()), (end, 0));
    assert_eq!(chosen.get(), None, "nothing chosen");
}

// The Setlist's slots, as rows and as tiles.
#[test]
fn the_setlist_scrolls_by_trackpad_and_wheel() {
    for (mode, n) in [("list", 40), ("grid", 100)] {
        let mut f = super::setlist_bar::on_setlist(&format!("wheel-setlist-{mode}"), 1, mode, 1, n);
        f.screen.resize(1280, 690);
        f.screen.frame();
        f.screen.frame();
        let ui = f.screen.ui.clone_strong();
        let s = ui.global::<crate::SetlistState>();
        let across = if s.get_grid() { s.get_columns() } else { 1 };
        let end = (n as i32 + across - 1) / across * 1000 - s.get_rows_view();
        let (w, h) = (1280. / ui.window().scale_factor(), ui.get_content_bottom());
        assert_eq!(down_and_up(&ui, (w / 3., h / 2.), &|| s.get_offset()), (end, 0), "{mode}");
    }
}

// The Parts list.
#[test]
fn the_parts_list_scrolls_by_trackpad_and_wheel() {
    let mut graph = super::parts::parts_graph();
    let part = graph["parts"][0].clone();
    for i in 0..30 {
        let mut p = part.clone();
        p["id"] = json!(100 + i);
        graph["parts"].as_array_mut().unwrap().insert(0, p);
    }
    let mut f = play_on_the_shell("wheel-parts", json!({"id": "p1", "name": "Grand", "unsaved": false}), graph);
    let ui = f.screen.ui.clone_strong();
    ui.global::<Bar>().invoke_action(5);
    f.screen.frame();
    f.screen.frame();
    assert_eq!(ui.get_screen(), 9, "the Parts list");
    let s = ui.global::<PartsState>();
    let t = ui.global::<crate::Theme>();
    let end = ((s.get_total() as f32 - s.get_area_height()) * 1000.).round() as i32;
    let y = ui.get_content_top() + t.get_margin() + t.get_small() + t.get_pad_narrow() + t.get_gap() + s.get_area_height() / 2.;
    let went = down_and_up(&ui, (t.get_margin() + 60., y), &|| s.get_offset());
    assert!((went.0 - end).abs() <= 1000 && went.1 == 0, "to the end ({end}) and back: {went:?}");
    assert_eq!(ui.get_screen(), 9, "nothing opened");
}

// The Library's sidebar, as lines and as bubbles.
#[test]
fn the_sidebar_scrolls_by_trackpad_and_wheel() {
    let mut s = scene("wheel-side", 0);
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
        let view = lib.get_side_height();
        let end = ((lib.get_side_total() as f32 - view) * 1000.).round() as i32;
        let went = down_and_up(&ui, (t.get_margin() + 20., ui.get_list_y() + t.get_margin() + view / 2.), &|| lib.get_side_offset());
        assert!((went.0 - end).abs() <= 1000 && went.1 == 0, "bubbles {bubbles}: to the end ({end}) and back: {went:?}");
    }
}

// Part Edit's chain column, over its tiles.
#[test]
fn the_part_edit_column_scrolls_by_trackpad_and_wheel() {
    let (f, _graph) = super::part_edit::long_chain("wheel-part-edit", 14);
    let ui = f.screen.ui.clone_strong();
    let e = ui.global::<crate::EditState>();
    let end = e.get_rows() * 1000 - e.get_rows_view();
    assert!(end > 3000, "longer than its view by {end}");
    let at = (ui.get_edit_column_w() / 2., ui.get_content_top() + 100.);
    assert_eq!(down_and_up(&ui, at, &|| e.get_offset()), (end, 0));
}

// The open apps' switcher.
#[test]
fn the_switcher_scrolls_by_trackpad_and_wheel() {
    let recent: Vec<serde_json::Value> = (0..32).map(|i| json!({"app": format!("com.example.app{i}"), "letGo": false})).collect();
    let mut f = super::switcher::on("wheel-switch", shell::Screen::Home);
    let state = json!({"recent": recent});
    super::switcher::serve(&mut f, &state);
    f.screen.ui.global::<Bar>().invoke_apps_tapped();
    super::switcher::serve(&mut f, &state);
    f.screen.frame();
    f.screen.frame();
    let ui = f.screen.ui.clone_strong();
    let s = ui.global::<crate::SwitcherState>();
    let end = 32_000 - s.get_rows_view();
    assert_eq!(down_and_up(&ui, (500., ui.get_content_bottom() / 2.), &|| s.get_first() * 1000 + s.get_shift()), (end, 0));
    assert!(super::switcher::open(&f), "nothing chosen");
}

// A Performance's controls, over their rows (the screen's own offset, as the bar asks for it).
#[test]
fn the_controls_scroll_by_trackpad_and_wheel() {
    let mut s = Screen::sized(1280, 300);
    let mut c = super::controls::controls_screen(&mut s, &super::controls::graph());
    super::controls::answer(&mut c);
    s.frame();
    let ui = s.ui.clone_strong();
    let state = ui.global::<crate::ControlsState>();
    let weak = ui.as_weak();
    state.on_scrolled(move |to| weak.unwrap().global::<crate::ControlsState>().set_offset(to));
    let view = (state.get_area_height() * 1000.).round() as i32;
    let end = state.get_total() * 1000 - view;
    assert!(end > 1000, "longer than its view by {end}");
    assert_eq!(down_and_up(&ui, (300., ui.get_content_top() + ui.global::<crate::Theme>().get_margin() + state.get_area_height() / 2.), &|| state.get_offset()), (end, 0));
}
