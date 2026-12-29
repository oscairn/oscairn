// SPDX-License-Identifier: AGPL-3.0-or-later
//! The two overlays shared by every screen that can pop one up — the menu (menu.slint) and the
//! notice (notice.slint) — audited against the owner's rules: at rest nothing is drawn and nothing
//! asks, every control fits the small window with a long name (nothing leaves the window, and the
//! rows page), and in the light theme the text reads on its fill and the cursor border shows. The
//! loading chip shares the same rules and is tested in loading.rs.

use super::*;
use crate::menu::{Item, Menu};
use crate::notice::Notice;
use crate::{MenuState, NoticeState, Theme as ThemeGlobal};

const LONG: &str = "A very long title for this overlay that really must be elided by the window fourty plus";

/// A menu that both pages (more rows than one view holds at 800x480) and carries long names.
fn long_menu() -> Vec<Item> {
    vec![
        Item::head("Heading over the rows that itself carries a very long name"),
        Item::choice("A first choice with an extremely long label that the menu must elide at tiny sizes", 1),
        Item::ticked("Second choice with a long label and a tick shown on the right", 2, true),
        Item::choice("Third", 3),
        Item::sub("A submenu whose label also has quite a long name indeed", vec![Item::choice("Inner one", 4), Item::choice("Inner two", 5)]),
        Item::choice("Sixth row that continues well past a single view", 6),
        Item::choice("Seventh row with another long label to make the list turn", 7),
        Item::choice("Eighth row, yet another one to page past", 8),
        Item::choice("Ninth and final row of the long list, off the first view", 9),
    ]
}

fn luminance(c: slint::Color) -> f64 {
    let lin = |v: u8| {
        let v = f64::from(v) / 255.;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.red()) + 0.7152 * lin(c.green()) + 0.0722 * lin(c.blue())
}

fn contrast(a: slint::Color, b: slint::Color) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// The window's pixels at or below `top` (the physical pixel the overlay's area starts at, the top
/// bar's foot) that hold a color near `c`, as (minx, miny, maxx, maxy) or None. Restricting the scan
/// to below the bar keeps the bar's own text and fills out of the measurements of the overlay.
fn bounds_near(s: &Screen, c: slint::Color, top: usize) -> Option<(usize, usize, usize, usize)> {
    let rgb = (i32::from(c.red()), i32::from(c.green()), i32::from(c.blue()));
    let near = |p: &Rgb8Pixel| (i32::from(p.r) - rgb.0).pow(2) + (i32::from(p.g) - rgb.1).pow(2) + (i32::from(p.b) - rgb.2).pow(2) <= 64;
    let (w, h) = (s.w, s.h);
    let top = top.min(h);
    let mut min_x = w;
    let mut min_y = h;
    let (mut max_x, mut max_y) = (0usize, 0usize);
    let mut any = false;
    for y in top..h {
        for x in 0..w {
            if near(&s.pixels[y * w + x]) {
                any = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    any.then_some((min_x, min_y, max_x, max_y))
}

/// The overlay's area starts at the bar's foot (`content-top`, the shell's), under the scale the test
/// set: scans below it leave the bar's own text and fills out of the measurements of the overlay.
fn overlay_top(s: &Screen) -> usize {
    let logical = s.ui.get_content_top();
    (logical as f64 * f64::from(s.scale)) as usize
}

/// The overlay fits the window at this scale: its own text, below the bar, stays inside the window
/// (nothing leaves it, so a long name is cut within, never spilled), and the cursor's focus border
/// is drawn in the theme.
fn holds_overlay(s: &Screen, which: &str) {
    let g = s.ui.global::<ThemeGlobal>();
    let top = overlay_top(s);
    for (color, name) in [(g.get_text(), "the text"), (g.get_muted(), "a muted line"), (g.get_accent(), "a tick or mark")] {
        // Ink in the window's last column or row is text the window cuts.
        if let Some((_minx, _miny, maxx, maxy)) = bounds_near(s, color, top) {
            assert!(maxx + 1 < s.w, "{which}: {name} reaches the window's right edge ({maxx} of {})", s.w);
            assert!(maxy + 1 < s.h, "{which}: {name} reaches the window's bottom ({maxy} of {})", s.h);
        }
    }
    assert!(bounds_near(s, g.get_focus(), top).is_some(), "{which}: the cursor's focus border is not drawn in the theme");
}

fn light(s: &mut Screen) {
    theme::apply(&s.ui, &theme::chosen(&theme::Places::default(), "oscairn-light", ""));
    s.frame();
}

// A notice is answered without touch, as the dial and the knobs reach it: the cursor moves onto a
// choice, a press chooses the number it is on (the notice is closed), Confirm with none open pressed
// leaves it alone, and Cancel closes it with nothing chosen. Every effect is the real one.
#[test]
fn a_notice_is_reached_without_touch() {
    let s = Screen::new();
    let ui = s.ui.clone_strong();
    let mut n = Notice::open(&ui, LONG, "Save changes before opening this Performance?", &["Save", "Discard", "Cancel"]);
    assert_eq!(ui.global::<NoticeState>().get_cursor(), -1, "none until the first move");
    assert_eq!(n.act(crate::nav::Action::Confirm(None)), crate::notice::Outcome::Stay, "a press with none chosen opens nothing");
    assert_eq!(n.act(crate::nav::Action::Move { pane: None, by: 1 }), crate::notice::Outcome::Stay);
    assert_eq!(ui.global::<NoticeState>().get_cursor(), 0, "the dial puts the cursor on the first choice");
    assert_eq!(n.act(crate::nav::Action::Move { pane: None, by: 1 }), crate::notice::Outcome::Stay);
    assert_eq!(ui.global::<NoticeState>().get_cursor(), 1, "the cursor moves along the choices");
    assert_eq!(ui.global::<NoticeState>().get_cursor(), 1);
    assert_eq!(n.act(crate::nav::Action::Confirm(None)), crate::notice::Outcome::Choose(1), "a press chooses the cursor's choice");
    assert!(!ui.global::<NoticeState>().get_open(), "a choice closes the notice");
    let mut n = Notice::open(&ui, LONG, "Delete this Performance?", &["Delete", "Cancel"]);
    assert_eq!(n.act(crate::nav::Action::Cancel(None)), crate::notice::Outcome::Close, "Cancel closes it with nothing chosen");
    assert!(!ui.global::<NoticeState>().get_open());
}

// The notice scrolls the same way the shared lists do (issue #269): when it holds more choices than a
// view fits a scroll bar shows (total > per-view), and the window keeps the cursor on a shown choice:
// a move past the view turns it, and the bar or a drag turns it too, the cursor on a shown one.
#[test]
fn the_notice_scrolls_a_list_longer_than_its_view() {
    let s = Screen::new();
    let ui = s.ui.clone_strong();
    let mut n = Notice::open(&ui, LONG, "Delete these six performances?", &["One", "Two", "Three", "Four", "Five", "Six"]);
    ui.global::<NoticeState>().set_per_view(2);
    ui.global::<NoticeState>().set_rows_view(2000);
    let ns = ui.global::<NoticeState>();
    assert!(ns.get_total() > ns.get_per_view(), "a longer list shows the scroll bar: {} choices, {} in a view", ns.get_total(), ns.get_per_view());
    // A dial move past the last shown choice turns the window so the cursor stays on a shown one
    // (the first move drops past the window, as a list's does; the second reaches the last choice).
    n.act(crate::nav::Action::Move { pane: None, by: 5 });
    n.act(crate::nav::Action::Move { pane: None, by: 5 });
    let ns = ui.global::<NoticeState>();
    assert_eq!(ns.get_cursor(), 5, "the cursor is on the last choice");
    assert!(
        i64::from(ns.get_cursor()) >= i64::from(ns.get_first()) && i64::from(ns.get_cursor()) < i64::from(ns.get_first()) + i64::from(ns.get_per_view()),
        "a move keeps the cursor on a shown choice: cursor {}, first {}",
        ns.get_cursor(),
        ns.get_first()
    );
    assert_eq!(ns.get_first(), 4, "the window turned to the whole view that holds the choice");
    // The bar or a drag asked for the first choice: the window turns back, the cursor on a shown one.
    n.scroll_to(0);
    let ns = ui.global::<NoticeState>();
    assert_eq!((ns.get_first(), ns.get_cursor()), (0, 0), "a scroll to the first choice: the window and the cursor on it");
    assert_eq!((ns.get_total(), ns.get_per_view()), (6, 2), "the list and view stay consistent");
}

// A menu and a notice shown over an at-rest screen cost nothing once they settle: with nothing
// changing, a tick draws no frame and the window is not animating (the sweep that moves the loading
// chip is not here).
#[test]
fn an_open_menu_or_notice_at_rest_draws_no_frame() {
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    let mut m = Menu::open(&ui, LONG, long_menu());
    m.start(1);
    s.frame();
    s.frame();
    assert!(!s.animating(), "the menu neither sweeps nor animates");
    assert_eq!(s.frame(), None, "a tick with nothing changing draws nothing over the menu");
    ui.global::<MenuState>().set_open(false);
    let mut n = Notice::open(&ui, LONG, "A long message to keep the choice from fitting in one line, wrapping as notices do to stay a normal question.", &["Save", "Discard", "Cancel"]);
    n.act(crate::nav::Action::Move { pane: None, by: 1 });
    s.frame();
    s.frame();
    assert!(!s.animating(), "the notice neither sweeps nor animates");
    assert_eq!(s.frame(), None, "a tick with nothing changing draws nothing over the notice");
}

// The menu (a dialog) scrolls the same way the shared lists do (issue #269): when it holds more rows
// than a view a scroll bar shows (total > the view), a drag or the bar puts the view where asked
// (continuously, in thousandths of a row), and the cursor sits on a shown row.
#[test]
fn the_menu_scrolls_a_list_longer_than_its_view() {
    let s = Screen::new();
    let ui = &s.ui;
    let mut m = Menu::open(ui, "M", long_menu());
    ui.global::<MenuState>().set_rows_per_view(3);
    ui.global::<MenuState>().set_rows_view(3000);
    m.show();
    let ms = ui.global::<MenuState>();
    assert!(ms.get_total() > ms.get_rows_per_view(), "a longer list shows the scroll bar: {} rows, {} in a view", ms.get_total(), ms.get_rows_per_view());
    m.scroll_to(8000);
    assert_eq!((ms.get_first(), ms.get_shift()), (6, 0), "a drag or the bar asked past the end: the last row's foot at the view's, not a page");
    m.scroll_to(2500);
    assert_eq!((ms.get_first(), ms.get_shift()), (2, 500), "the view is where it was asked, between two rows");
    let shown: Vec<(String, bool)> = ms.get_rows().iter().map(|r| (r.label.to_string(), r.cursor)).collect();
    assert!(shown.iter().any(|r| r.1), "the cursor is on a shown row after the scroll");
    m.scroll_to(0);
    assert_eq!(ms.get_first(), 0, "back to the first view");
    assert!(ms.get_rows().iter().any(|r| r.cursor), "a cursor is still on a shown row");
    assert_eq!((ms.get_total(), ms.get_first()), (9, 0), "the list and view stay consistent");
}

// A modal shows its scroll bar only when its content is taller than its view (issue #269): the menu (a dialog) when it holds
// more rows than a view, the notice when its question overflows the window; both fit it and show none. The notice's bar shows when
// its total passes the choices that fit.
#[test]
fn a_menu_and_a_notice_show_their_bar_only_when_they_overflow() {
    // The menu: a longer list shows the bar, a list that fits shows none.
    let s = Screen::new();
    let ui = s.ui.clone_strong();
    let mut tall = Menu::open(&ui, "M", long_menu());
    ui.global::<MenuState>().set_rows_per_view(3);
    ui.global::<MenuState>().set_rows_view(3000);
    tall.show();
    let ms = ui.global::<MenuState>();
    assert!(ms.get_total() > ms.get_rows_per_view(), "a longer list shows the scroll bar: {} rows, {} in a view", ms.get_total(), ms.get_rows_per_view());
    let mut short = Menu::open(&ui, "S", vec![Item::choice("Only", 1), Item::choice("Two", 2)]);
    ui.global::<MenuState>().set_rows_per_view(5);
    ui.global::<MenuState>().set_rows_view(5000);
    short.show();
    let ms = ui.global::<MenuState>();
    assert!(ms.get_total() <= ms.get_rows_per_view(), "a list that fits shows no scroll bar: {} rows, {} in a view", ms.get_total(), ms.get_rows_per_view());
    // The notice: many choices overflow the small window and show the bar; one choice fits and shows none.
    let mut s = Screen::sized(800, 480);
    let ui = s.ui.clone_strong();
    let many = ["A fairly long choice label"; 18];
    Notice::open(&ui, "Many", "A message.", &many);
    s.frame();
    s.frame();
    let ns = ui.global::<NoticeState>();
    assert!(ns.get_total() > ns.get_per_view(), "a notice taller than the view shows its scroll bar ({} choices)", many.len());
    // The bar is the theme's width, nothing around it.
    let t = ui.global::<crate::Theme>();
    assert_eq!(ui.get_notice_bar_w(), t.get_scroll_lane(), "the notice's bar is the lane wide");
    Notice::open(&ui, "Just", "A short message.", &["OK"]);
    s.frame();
    s.frame();
    let ns = ui.global::<NoticeState>();
    assert!(ns.get_total() <= ns.get_per_view(), "a notice that fits shows no scroll bar");
    assert_eq!(ui.get_notice_bar_w(), 0., "a notice that fits has no bar to measure");
}

// A long menu fits the small window in the light theme: at 800x480 and at the FANTOM-07's 1280x720 at
// scale 1.55 the rows' text and the page marks stay inside the window, nothing reaches an edge, and
// the cursor's focus border is drawn in the light theme.
#[test]
fn the_menu_fits_the_small_window_in_the_light_theme() {
    let mut s = Screen::sized(800, 480);
    light(&mut s);
    let ui = s.ui.clone_strong();
    let mut m = Menu::open(&ui, LONG, long_menu());
    m.start(1);
    s.frame();
    s.frame();
    assert!(!s.animating());
    holds_overlay(&s, "menu-800x480");
    png(&s, "menu-overlay-800x480");
    theme::apply(&ui, &theme::chosen(&theme::Places::default(), "", ""));

    let mut s = Screen::sized(1280, 720);
    light(&mut s);
    let ui = s.ui.clone_strong();
    let mut m = Menu::open(&ui, LONG, long_menu());
    m.start(1);
    s.set_scale(1.55);
    s.frame(); // the window lays out at the new scale and the menu pages to the rows that fit
    m.show();
    s.frame();
    holds_overlay(&s, "menu-1280x720@1.55");
    png(&s, "menu-overlay@1.55");
    s.set_scale(1.0);
}

// The same for a notice: a long title and a wrapping message fit the small window and the FANTOM's,
// nothing reaches an edge, and the cursor border is drawn in the light theme.
#[test]
fn the_notice_fits_the_small_window_in_the_light_theme() {
    let mut s = Screen::sized(800, 480);
    light(&mut s);
    let ui = s.ui.clone_strong();
    let mut n = Notice::open(&ui, LONG, "A long message to keep the choice from fitting in one line, wrapping as notices do to stay a normal question.", &["Save", "Discard", "Cancel"]);
    n.act(crate::nav::Action::Move { pane: None, by: 1 });
    s.frame();
    s.frame();
    assert!(!s.animating());
    holds_overlay(&s, "notice-800x480");
    png(&s, "notice-overlay-800x480");
    theme::apply(&ui, &theme::chosen(&theme::Places::default(), "", ""));

    let mut s = Screen::sized(1280, 720);
    light(&mut s);
    let ui = s.ui.clone_strong();
    let mut n = Notice::open(&ui, LONG, "A long message to keep the choice from fitting in one line, wrapping as notices do to stay a normal question.", &["Save", "Discard", "Cancel"]);
    n.act(crate::nav::Action::Move { pane: None, by: 1 });
    s.set_scale(1.55);
    s.frame();
    let _ = n.act(crate::nav::Action::Move { pane: None, by: 0 });
    s.frame();
    holds_overlay(&s, "notice-1280x720@1.55");
    png(&s, "notice-overlay@1.55");
    s.set_scale(1.0);
}

// The menu and the notice read in the light theme: the body text of a row at least 4.5 to 1 against
// the surface it sits on, a title at least 3 to 1 against the panel, a small muted line at least 4.5
// to 1, measured from the theme's own tokens.
#[test]
fn the_menu_and_notice_read_in_the_light_theme() {
    let mut s = Screen::new();
    light(&mut s);
    let g = s.ui.global::<ThemeGlobal>();
    let row = contrast(g.get_text(), g.get_surface());
    assert!(row >= 4.5, "the rows' text on the surface is {row:.1} to 1");
    let title = contrast(g.get_text(), g.get_raised());
    assert!(title >= 3.0, "a title on the panel is {title:.1} to 1");
    let muted = contrast(g.get_muted(), g.get_raised());
    assert!(muted >= 4.5, "a small muted line on the panel is {muted:.1} to 1");
    theme::apply(&s.ui, &theme::chosen(&theme::Places::default(), "", ""));
}

// The overlays are the theme's: no length, color or time of their own in the .slint that draws them,
// as the loading chip's own test holds for loading.slint.
#[test]
fn the_menu_notice_and_switcher_have_no_size_color_or_time_literals() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("slint");
    for file in ["menu.slint", "notice.slint", "switcher.slint"] {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            assert!(!code.contains('#'), "{file}:{}: a literal color: {line}", n + 1);
            for word in code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')) {
                let digits: String = word.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
                let unit = &word[digits.len()..];
                assert!(digits.is_empty() || digits == "0" || !["px", "ms", "s"].contains(&unit), "{file}:{}: a literal size or time {word}: {line}", n + 1);
            }
        }
    }
}

// A choice that is held (erasing everything, #205) under a finger: down starts it and up ends it (the tap said
// too, the notice refuses: tests/settings_shell.rs); the other choice is only tapped. It fills in the danger color while it is held.
#[test]
fn a_held_choice_hears_the_finger_down_and_up() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let mut s = Screen::sized(800, 480);
    let ui = s.ui.clone_strong();
    Notice::open(&ui, "Erase everything?", "All of it.", &["Cancel", "Hold 3 seconds to erase"]).hold(1);
    let ns = ui.global::<NoticeState>();
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let say = |what: &str| {
        let (said, what) = (said.clone(), what.to_string());
        move || said.borrow_mut().push(what.clone())
    };
    ns.on_pressed(say("pressed"));
    ns.on_released(say("released"));
    let tapped = said.clone();
    ns.on_tapped(move |i| tapped.borrow_mut().push(format!("tapped {i}")));
    s.frame();
    s.frame();
    let mut heard = Vec::new();
    for y in (0..480).step_by(8) {
        let position = slint::LogicalPosition::new(400.0, y as f32);
        s.window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        let down = said.take();
        s.window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        heard.push((down, said.take()));
    }
    heard.retain(|h| !h.0.is_empty() || !h.1.is_empty());
    heard.dedup();
    let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    assert_eq!(heard, [(vec![], words(&["tapped 0", "released"])), (words(&["pressed"]), words(&["tapped 1", "released"]))]);
    let before = s.pixels.clone();
    ns.set_holding(true);
    s.frame();
    std::thread::sleep(crate::notice::HOLD / 2);
    s.frame();
    png(&s, "notice-held");
    let filled = s.pixels.iter().zip(&before).filter(|(a, b)| a != b).count();
    std::thread::sleep(crate::notice::HOLD / 2);
    s.frame();
    let whole = s.pixels.iter().zip(&before).filter(|(a, b)| a != b).count();
    assert!(filled > 0 && filled < whole, "it fills as it is held: {filled}, {whole}");
}

// A long message never pushes the notice's choices out of reach (issue #269): the message scrolls with the choices as
// rows above them, the bar shows, the dial reaches the last choice and a press chooses it, and the dial back up past the
// first choice scrolls the message's top into view with no choice under the cursor.
#[test]
fn a_long_message_scrolls_with_the_choices() {
    let mut s = Screen::sized(800, 480);
    let ui = s.ui.clone_strong();
    let message = "This plugin was made by a source the library does not know, and its code runs inside the engine. ".repeat(16);
    let mut n = Notice::open(&ui, "Open code from an unknown source?", &message, &["Open", "Open once", "Cancel"]);
    s.frame();
    s.frame();
    let ns = ui.global::<NoticeState>();
    assert!(ns.get_lead() > 1, "the message takes rows above the choices: {}", ns.get_lead());
    assert!(ns.get_lead() + ns.get_total() > ns.get_per_view(), "the message and the choices do not fit the view");
    assert_eq!(ui.get_notice_bar_w(), ui.global::<crate::Theme>().get_scroll_lane(), "the bar shows");
    for _ in 0..3 {
        n.act(crate::nav::Action::Move { pane: None, by: 1 });
    }
    s.frame();
    let ns = ui.global::<NoticeState>();
    assert_eq!(ns.get_cursor(), 2, "the dial reaches the last choice");
    let last = ns.get_lead() + 2;
    let top = ns.get_first() * 1000 + ns.get_shift();
    assert!(top <= last * 1000 && (last + 1) * 1000 <= top + ns.get_rows_view(), "the last choice is wholly in view: offset {top}, view {}", ns.get_rows_view());
    png(&s, "notice-long-message");
    for _ in 0..3 + ns.get_lead() {
        n.act(crate::nav::Action::Move { pane: None, by: -1 });
    }
    let ns = ui.global::<NoticeState>();
    assert_eq!((ns.get_first(), ns.get_shift(), ns.get_cursor()), (0, 0, -1), "the dial up reaches the message's top, no choice under the cursor");
    assert_eq!(n.act(crate::nav::Action::Confirm(None)), crate::notice::Outcome::Stay, "a press on the message chooses nothing");
    n.act(crate::nav::Action::End(1));
    assert_eq!(n.act(crate::nav::Action::Confirm(None)), crate::notice::Outcome::Choose(2), "a press on the last choice chooses it");
}

// The install prompt (#710) is a notice: calm for a trusted publisher (nothing in the danger color), an unknown publisher
// marked in it apart from the message; the dial reaches its choices and a press answers. Pictured at the FANTOM-07's
// size and scale and in a desktop window: target/screens/apps-prompt-*.png.
#[test]
fn the_install_prompt_is_calm_and_marks_an_unknown_publisher() {
    use crate::apps::prompt::{Answer, Prompt};
    let app = |status: &str, asks: &[&str], granted: Option<&[&str]>| {
        json!([{"kind": "app", "id": "com.example.gig", "name": "Gig", "version": "2.0.0", "status": status, "key": if status == "unsigned" { "" } else { "0123456789abcdef" }, "keyName": "Example Audio", "permissions": asks, "granted": granted}])
    };
    let danger = |s: &Screen| {
        let d = s.ui.global::<ThemeGlobal>().get_danger();
        s.pixels.iter().filter(|p| p.r.abs_diff(d.red()) < 8 && p.g.abs_diff(d.green()) < 8 && p.b.abs_diff(d.blue()) < 8).count()
    };
    let show = |s: &mut Screen, prompt: &Prompt| {
        let page = prompt.page();
        let choices: Vec<&str> = page.choices.iter().map(String::as_str).collect();
        let n = Notice::open(&s.ui, &page.title, &page.message, &choices);
        Notice::warn(&s.ui, &page.warning);
        s.frame();
        s.frame();
        n
    };
    for (w, h, scale, size) in [(1280, 720, 1.55, "fantom"), (1600, 1000, 1.0, "desktop")] {
        let mut s = Screen::sized(w, h);
        s.set_scale(scale);
        let pages = [
            ("first", app("trusted", &["play", "library", "system"], None), 0),
            ("unknown", app("unknown", &["play", "midi"], None), 0),
            ("unsigned", app("unsigned", &["library"], None), 0),
            ("update", app("trusted", &["library", "network"], Some(&["library"])), 0),
            ("system", app("trusted", &["play", "library", "system"], None), 1),
        ];
        for (name, code, at) in pages {
            let mut prompt = Prompt::from_code(&code).unwrap();
            for _ in 0..at {
                assert!(matches!(prompt.answer(Some(0)), Answer::Next(_)));
            }
            let mut n = show(&mut s, &prompt);
            // Without touch: the dial lands on the first choice, a press answers it.
            n.act(crate::nav::Action::Move { pane: None, by: 1 });
            s.frame();
            assert_eq!(s.ui.global::<NoticeState>().get_cursor(), 0, "{name}: the dial reaches the first choice");
            let marked = danger(&s) > 0;
            assert_eq!(marked, name == "unknown" || name == "unsigned", "{name} at {size}: the danger color only for an unknown publisher");
            png(&s, &format!("apps-prompt-{name}-{size}"));
            assert_eq!(n.act(crate::nav::Action::Confirm(None)), crate::notice::Outcome::Choose(0), "{name}: a press answers");
        }
    }
}

// A name from a package may hold anything (L2 of the #714 review): line breaks, bidi overrides, a hundred characters.
// The prompt draws it flattened and cut, so the publisher line, the permissions, the mark and both choices all fit the
// FANTOM-07's screen without scrolling, and the mark is drawn. Pictured: target/screens/apps-prompt-hostile-name-fantom.png.
#[test]
fn the_install_prompt_draws_a_hostile_name_flattened_with_everything_in_view() {
    use crate::apps::prompt::Prompt;
    let name = format!("Gig{}\u{202E}Trusted Studio{}", "\n".repeat(60), "!".repeat(110));
    let code = json!([{"kind": "app", "id": "com.example.gig", "name": name, "version": "2.0.0\n\n\n\n", "status": "unknown", "key": "0123456789abcdef", "keyName": "Example\n\n\nAudio", "publicKey": "pk", "permissions": ["play", "midi"], "granted": null}]);
    let mut s = Screen::sized(1280, 720);
    s.set_scale(1.55);
    let page = Prompt::from_code(&code).unwrap().page();
    let choices: Vec<&str> = page.choices.iter().map(String::as_str).collect();
    let _n = Notice::open(&s.ui, &page.title, &page.message, &choices);
    Notice::warn(&s.ui, &page.warning);
    s.frame();
    s.frame();
    let ns = s.ui.global::<NoticeState>();
    assert!(!ns.get_title().contains('\n') && !ns.get_title().contains('\u{202E}'), "{:?}", ns.get_title());
    assert!(ns.get_lead() + ns.get_total() <= ns.get_per_view(), "the message and both choices fit without scrolling: lead {}, {} choices, {} fit", ns.get_lead(), ns.get_total(), ns.get_per_view());
    let d = s.ui.global::<ThemeGlobal>().get_danger();
    assert!(s.pixels.iter().any(|p| p.r.abs_diff(d.red()) < 8 && p.g.abs_diff(d.green()) < 8 && p.b.abs_diff(d.blue()) < 8), "the unknown-publisher mark is drawn");
    png(&s, "apps-prompt-hostile-name-fantom");
}

/// The install modal (#986) with `n` steps, the third under way.
fn install_modal(ui: &crate::Shell, n: usize) {
    let state = ui.global::<crate::InstallState>();
    let step = |i: usize| {
        let (kind, label) = match i {
            0 => ("plan", "Dependency plan"),
            i if i + 1 == n => ("import", "264 Performances & 368 Sounds"),
            _ => ("package", "A package with a long name that is cut"),
        };
        let state = if i < 2 { "done" } else if i == 2 { "active" } else { "pending" };
        crate::InstallStep { kind: kind.into(), label: label.into(), detail: "1.0.0".into(), size: if i == 2 { "24.8 MB / 42.6 MB" } else { "42.6 MB" }.into(), state: state.into() }
    };
    let segments: Vec<crate::InstallSegment> = (0..n).map(|i| crate::InstallSegment { state: step(i).state, fill: if i == 2 { 0.58 } else { 1.0 } }).collect();
    state.set_title("Installing a-factory-library-with-a-long-file-name.olib".into());
    state.set_percent(41);
    state.set_step_kind("package".into());
    state.set_step_line(format!("Step 3 of {n} · A package with a long name that is cut").into());
    state.set_bytes("24.8 MB / 42.6 MB".into());
    state.set_steps(slint::ModelRc::new(slint::VecModel::from((0..n).map(step).collect::<Vec<_>>())));
    state.set_segments(slint::ModelRc::new(slint::VecModel::from(segments)));
    state.set_first(1);
    state.set_open(true);
}

// #986: the install modal fits the small window and the FANTOM's at its scale, however many steps: the panel inside the
// window, its steps scrolled in what height is left, nothing reaching an edge, Cancel under the cursor in the light theme.
#[test]
fn the_install_modal_fits_the_small_window_and_the_fantoms() {
    for (w, h, scale, name) in [(800, 480, 1.0, "install-800x480"), (1280, 720, 1.55, "install-1280x720@1.55"), (1920, 1080, 1.0, "install-1920x1080")] {
        for n in [3, 14] {
            let mut s = Screen::sized(w, h);
            light(&mut s);
            let ui = s.ui.clone_strong();
            s.set_scale(scale);
            install_modal(&ui, n);
            s.frame();
            s.frame();
            let (y, panel) = (ui.get_install_panel_y(), ui.get_install_panel_h());
            let tall = h as f32 / scale;
            assert!(y >= 0.0 && y + panel <= tall + 0.5, "{name}, {n} steps: the panel {y}+{panel} of {tall}");
            holds_overlay(&s, &format!("{name}-{n}"));
            png(&s, &format!("{name}-{n}"));
            s.set_scale(1.0);
            ui.global::<crate::InstallState>().set_open(false);
            theme::apply(&ui, &theme::chosen(&theme::Places::default(), "", ""));
        }
    }
}
