// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where a plugin's tabs go (RFC 0051 step 2, #622): the host places them by context, along the bottom in Part Edit's pane
//! (the pages' strip lowest, the tabs' over it) and on a device with its knobs under the screen, `auto` elsewhere, with the
//! theme's placement and then the person's Tab placement setting over the context. Each placement by the dial, the arrows
//! and the page keys, and by touch; FM's view and a generic page in Part Edit; pictures of FM, the organ and a generic
//! page in Part Edit at the FANTOM's 1280x720 at 1.55 and in a desktop window, in target/screens as tab-placement-*.png.
//! A layout file's own placements (RFC 0051 step 3, #623): three levels of pages on three sides, drawn, walked without
//! touch and touched, the host's placement where a level does not fit, in target/screens as layout-tabs-*.png.

use super::*;
use crate::nav::Action;
use crate::params::Request;
use crate::{EditState, EditTile, GridState, TabPlacement, Theme};

/// Part Edit's chain column beside the page (the shell's `part-edit`: the Params screen with a chain), or none.
pub(super) fn in_part_edit(s: &mut Screen, on: bool) {
    let tiles: Vec<EditTile> = if on { [("PART", 0), ("Synth", 1), ("+ Add", 5)].iter().map(|&(n, kind)| EditTile { name: n.into(), kind, ..Default::default() }).collect() } else { vec![] };
    let e = s.ui.global::<EditState>();
    e.set_tiles(slint::ModelRc::new(slint::VecModel::from(tiles)));
    e.set_chosen(i32::from(on));
    s.frame();
}

pub(super) fn fixture(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The value's number, as a text.
fn number(_: u32, v: f64) -> String {
    format!("{}", (v * 100.).round() / 100.)
}

/// Answers the texts asked for with `text` of the parameter and value.
fn answer(p: &mut crate::params::Screen, text: &dyn Fn(u32, f64) -> String) {
    for _ in 0..40 {
        for (r, _, _) in std::mem::take(&mut p.out) {
            if let Request::Text(id, bits) = r {
                p.reply(Request::Text(id, bits), Ok(json!({"text": text(id, f64::from_bits(bits))})));
            }
        }
    }
}

/// A plugin's page (`layouts` none: the generated list) at `w` x `h` and `scale` in the keyboard's theme, in Part Edit's pane
/// or not, every parameter at its default.
pub(super) fn open(list: &serde_json::Value, layouts: Vec<String>, size: (usize, usize, f32), pane: bool) -> (Screen, crate::params::Screen) {
    open_with(list, layouts, size, pane, &number)
}

/// The same with the plugin's value texts as `text` gives them.
pub(super) fn open_with(list: &serde_json::Value, layouts: Vec<String>, (w, h, scale): (usize, usize, f32), pane: bool, text: &dyn Fn(u32, f64) -> String) -> (Screen, crate::params::Screen) {
    fit_to_window();
    let mut s = Screen::sized(w, h);
    theme::apply(&s.ui, &theme::chosen(&theme::Places::default(), "oscairn-block", ""));
    s.set_scale(scale);
    s.ui.set_screen(7);
    set_title(&s.ui, &["Part 1 · Keys", "Synth"]);
    in_part_edit(&mut s, pane);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "Synth");
    p.set_layouts(layouts);
    p.shown();
    std::mem::take(&mut p.out);
    p.reply(Request::List, Ok(list.clone()));
    let values: Vec<serde_json::Value> = list["parameters"].as_array().unwrap().iter().map(|q| json!({"node": 2, "param": q["id"], "value": q["defaultValue"]})).collect();
    p.reply(Request::Values, Ok(json!({ "values": values })));
    answer(&mut p, text);
    s.frame();
    p.shown();
    answer(&mut p, text);
    s.frame();
    (s, p)
}

pub(super) const FANTOM: (usize, usize, f32) = (1280, 720, 1.55);
pub(super) const DESKTOP: (usize, usize, f32) = (1600, 1000, 1.);

#[derive(Debug, PartialEq)]
enum On {
    Nothing,
    Page(i32),
    Tab(i32),
    Sub(i32),
    Tile(usize),
}

fn on(ui: &Shell) -> On {
    let g = ui.global::<GridState>();
    let tile = g.get_tiles().iter().position(|t| t.cursor);
    match (g.get_page_cursor(), g.get_tab_cursor(), g.get_sub_cursor(), tile) {
        (-1, -1, -1, None) => On::Nothing,
        (p, -1, -1, None) => On::Page(p),
        (-1, t, -1, None) => On::Tab(t),
        (-1, -1, t, None) => On::Sub(t),
        (-1, -1, -1, Some(t)) => On::Tile(t),
        other => panic!("more than one cursor: {other:?}"),
    }
}

/// A docked strip's height (TabPages `strip-h`).
fn strip(ui: &Shell) -> f32 {
    ui.global::<Theme>().get_touch() * 0.77
}

/// How many pixels of the selected tab's fill lie in the window's rows `y0` to `y1` (logical) across the grid.
fn selected_in(s: &Screen, y0: f32, y1: f32) -> usize {
    let k = s.w as f32 / s.ui.window().size().to_logical(s.ui.window().scale_factor()).width;
    let on = s.ui.global::<Theme>().get_tab_on();
    let x0 = (s.ui.get_grid_x() * k) as usize;
    let x1 = ((s.ui.get_grid_x() + s.ui.get_grid_width()) * k) as usize;
    ((y0 * k).max(0.) as usize..((y1 * k) as usize).min(s.h)).flat_map(|y| (x0..x1.min(s.w)).map(move |x| (x, y))).filter(|&(x, y)| {
        let p = s.pixels[y * s.w + x];
        (p.r, p.g, p.b) == (on.red(), on.green(), on.blue())
    }).count()
}

// The placement by context and setting: in Part Edit's pane the tabs go along the bottom (both strips docked there, the
// selected tab's fill drawn in the bottom band and not at the top), elsewhere `auto` (strips or rails by the area); a
// theme's own placement goes over the context, and the person's setting over both, each of top, side and bottom, Automatic
// giving the context back. Every screen reads the placement drawn (GridState.layout, 0 strips on top, 1 rails, 2 bottom).
#[test]
fn the_tabs_go_where_the_context_says_and_the_setting_overrides() {
    let list = super::tabs::five_pages();
    for size in [FANTOM, DESKTOP] {
        let (mut s, mut p) = open(&list, vec![], size, true);
        let ui = s.ui.clone_strong();
        let g = ui.global::<GridState>();
        let t = ui.global::<Theme>();
        let layout = |s: &mut Screen, p: &mut crate::params::Screen| {
            s.frame();
            p.shown();
            s.frame();
            s.ui.global::<GridState>().get_layout()
        };
        assert_eq!(layout(&mut s, &mut p), 2, "{size:?}: Part Edit's pane: along the bottom");
        let (top, bottom) = (ui.get_content_top(), ui.get_content_bottom());
        let band = 2. * strip(&ui);
        assert!(selected_in(&s, bottom - band, bottom) > 50, "{size:?}: the selected tabs are drawn along the bottom");
        assert_eq!(selected_in(&s, top, top + band + t.get_margin()), 0, "{size:?}: and nothing of them at the top");
        let view = g.get_view_height();
        assert!((view - (bottom - top - 2. * t.get_margin() - band)).abs() < 0.5, "{size:?}: the tiles stop over the two strips: {view}");
        // Out of Part Edit (a desktop window, a full page): auto, never bottom.
        in_part_edit(&mut s, false);
        assert!(layout(&mut s, &mut p) < 2, "{size:?}: elsewhere automatic: strips or rails");
        // The person's setting wins everywhere; Automatic gives the context back.
        for (setting, want) in [(TabPlacement::Bottom, 2), (TabPlacement::Top, 0), (TabPlacement::Side, 1)] {
            for pane in [true, false] {
                in_part_edit(&mut s, pane);
                t.set_tab_placement_setting(setting);
                assert_eq!(layout(&mut s, &mut p), want, "{size:?}: {setting:?} chosen, in the pane {pane}");
            }
        }
        t.set_tab_placement_setting(TabPlacement::Auto);
        in_part_edit(&mut s, true);
        assert_eq!(layout(&mut s, &mut p), 2, "{size:?}: Automatic: the context again");
        // A theme's own placement goes over the context, the person's over the theme's.
        t.set_tab_placement(TabPlacement::Side);
        assert_eq!(layout(&mut s, &mut p), 1, "{size:?}: the theme's side");
        t.set_tab_placement_setting(TabPlacement::Bottom);
        assert_eq!(layout(&mut s, &mut p), 2, "{size:?}: the person's bottom over the theme's side");
    }
}

// A plugin's full page on a device with its knobs under the screen (the FANTOM-07's own profile, #907): along the bottom by
// default, as in Part Edit's pane; knobs beside the screen or none (the Kick, a computer) leave it automatic, and the person's
// setting still wins.
#[test]
fn a_full_pages_tabs_go_by_the_knobs_under_the_screen() {
    use crate::{KnobEdge, ScreenKnobs};
    let list = super::tabs::five_pages();
    let device = Fixture::on("tabs-fantom-07", Some("fantom-07"));
    let knobs = device.screen.ui.global::<ScreenKnobs>();
    let fantom = (knobs.get_count(), knobs.get_edge());
    let (mut s, mut p) = open(&list, vec![], FANTOM, false);
    let ui = s.ui.clone_strong();
    let mut layout = |(count, edge): (i32, KnobEdge), setting| {
        ui.global::<ScreenKnobs>().set_count(count);
        ui.global::<ScreenKnobs>().set_edge(edge);
        ui.global::<Theme>().set_tab_placement_setting(setting);
        s.frame();
        p.shown();
        s.frame();
        ui.global::<GridState>().get_layout()
    };
    assert_eq!(layout(fantom, TabPlacement::Auto), 2, "the FANTOM-07: along the bottom");
    assert_eq!(layout(fantom, TabPlacement::Side), 1, "the person's rails");
    assert_eq!(layout(fantom, TabPlacement::Top), 0, "the person's strips on top");
    assert!(layout((4, KnobEdge::Right), TabPlacement::Auto) < 2, "knobs at the right: automatic");
    assert!(layout((0, KnobEdge::Bottom), TabPlacement::Auto) < 2, "no knobs: automatic");
}

// Without touch, tabs along the bottom: the first tile is the top (Up leaves for the top bar), the dial goes from the last
// tile onto the tabs' strip (on the tab shown), along it, then onto the pages' strip under it (on the page shown); nothing
// opens until a press; back again the same way to the last tile. The arrows: down from the last row to the tabs, down to
// the pages, up the same way; along a strip, clamped. The page keys step pages and tabs wherever the strips are.
#[test]
fn bottom_tabs_by_the_dial_and_buttons() {
    let list = super::tabs::five_pages();
    for size in [FANTOM, DESKTOP] {
        let (s, mut p) = open(&list, vec![], size, true);
        let ui = s.ui.clone_strong();
        let g = ui.global::<GridState>();
        assert_eq!(g.get_layout(), 2);
        let n = g.get_tiles().row_count();
        assert!(n > 1, "the page has rows");
        p.act(Action::Move { pane: None, by: 1 });
        assert_eq!(on(&ui), On::Tile(0));
        assert!(p.at_top(), "{size:?}: no row over the tiles: the first tile is the top");
        p.act(Action::Move { pane: None, by: -1 });
        assert_eq!(on(&ui), On::Tile(0), "nothing over it");
        p.act(Action::Move { pane: None, by: n as i32 - 1 });
        assert_eq!(on(&ui), On::Tile(n - 1));
        p.act(Action::Move { pane: None, by: 1 });
        assert_eq!(on(&ui), On::Tab(0), "{size:?}: past the last tile: the tabs' strip, on the tab shown");
        assert!(!p.at_top());
        p.act(Action::Move { pane: None, by: 7 });
        assert_eq!(on(&ui), On::Tab(7));
        p.act(Action::Move { pane: None, by: 1 });
        assert_eq!(on(&ui), On::Page(0), "{size:?}: past the last tab: the pages' strip under it, on the page shown");
        p.act(Action::Move { pane: None, by: 1 });
        assert_eq!((on(&ui), g.get_page()), (On::Page(1), 0), "along the pages, nothing opened");
        p.act(Action::Move { pane: None, by: 10 });
        assert_eq!(on(&ui), On::Page(4), "the last stop");
        p.act(Action::Move { pane: None, by: -5 });
        assert_eq!(on(&ui), On::Tab(0), "back past the first page: the tabs' strip, on the tab shown");
        p.act(Action::Move { pane: None, by: 7 });
        p.act(Action::Confirm(None));
        assert_eq!((g.get_page(), g.get_tab(), on(&ui)), (0, 7, On::Tab(7)), "a press opens the tab, the cursor stays");
        p.act(Action::Move { pane: None, by: -8 });
        let n = g.get_tiles().row_count();
        assert_eq!(on(&ui), On::Tile(n - 1), "back past the first tab: the last tile");
        // The arrows.
        p.act(Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(on(&ui), On::Tab(7), "down from the last row: the tabs, on the one shown");
        p.act(Action::Arrow { dx: -1, dy: 0 });
        assert_eq!(on(&ui), On::Tab(6), "along");
        p.act(Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(on(&ui), On::Page(0), "down: the pages");
        p.act(Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(on(&ui), On::Page(0), "nothing under them");
        p.act(Action::Arrow { dx: -1, dy: 0 });
        assert_eq!(on(&ui), On::Page(0), "clamped at the start");
        p.act(Action::Arrow { dx: 1, dy: 0 });
        p.act(Action::Confirm(None));
        assert_eq!((g.get_page(), g.get_tabs().row_count(), on(&ui)), (1, 0, On::Page(1)), "a press opens the page (it has no tabs)");
        p.act(Action::Arrow { dx: 0, dy: -1 });
        assert!(matches!(on(&ui), On::Tile(_)), "up from the pages, with no tabs: the tiles");
        // The page keys step pages (and a page's tabs) wherever the strips are.
        p.act(Action::Page(1));
        assert_eq!(g.get_page(), 2);
        p.act(Action::Page(-1));
        p.act(Action::Page(-1));
        assert_eq!((g.get_page(), g.get_tab()), (0, 7), "back to the first page, on its last tab");
    }
}

// By touch, tabs along the bottom: a touch on the pages' strip (the lowest) opens that page, one on the tabs' strip over it
// that tab; the strips span the pane, the column at their left untouched.
#[test]
fn bottom_tabs_by_touch() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let list = super::tabs::five_pages();
    for size in [FANTOM, DESKTOP] {
        let (mut s, mut p) = open(&list, vec![], size, true);
        let ui = s.ui.clone_strong();
        let g = ui.global::<GridState>();
        let picked: std::rc::Rc<std::cell::RefCell<Vec<(&str, i32)>>> = Default::default();
        let l = picked.clone();
        g.on_show_page(move |i| l.borrow_mut().push(("page", i)));
        let l = picked.clone();
        g.on_show_tab(move |i| l.borrow_mut().push(("tab", i)));
        let tap = |x: f32, y: f32| {
            let position = slint::LogicalPosition::new(x, y);
            ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
            ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
            ui.window().dispatch_event(WindowEvent::PointerExited);
        };
        let (x0, w, bottom, h) = (ui.get_grid_x(), ui.get_grid_width(), ui.get_content_bottom(), strip(&ui));
        // The pages share the strip's width equally (five here).
        tap(x0 + w * 3.5 / 5., bottom - h / 2.);
        assert_eq!(picked.borrow().as_slice(), [("page", 3)], "{size:?}: the fourth page, at the very bottom");
        p.show_page(3);
        s.frame();
        assert_eq!(g.get_page(), 3);
        p.show_page(0);
        s.frame();
        p.shown();
        s.frame();
        picked.borrow_mut().clear();
        tap(x0 + w / 2., bottom - h * 1.5);
        let tab = match picked.borrow().as_slice() {
            [("tab", i)] => *i,
            other => panic!("{size:?}: the tabs' strip over the pages' takes a touch: {other:?}"),
        };
        p.show_tab(tab);
        s.frame();
        assert_eq!((g.get_page(), g.get_tab()), (0, tab), "{size:?}: that tab opens");
        picked.borrow_mut().clear();
        tap(x0 - 20., bottom - h / 2.);
        assert!(picked.borrow().is_empty(), "{size:?}: the column beside the pane is not a tab");
    }
}

// Pictures: the organ and a generic page in Part Edit at the FANTOM's size and in a desktop window's, and each in a
// desktop window outside Part Edit (automatic), in the keyboard's theme, in target/screens as tab-placement-*.png.
#[test]
fn tab_placement_pictures() {
    let organ: serde_json::Value = super::drawbars::organ();
    let organ_layouts = vec![fixture("organ-layout.json"), fixture("organ-layout-compact.json")];
    let generic = super::tabs::five_pages();
    for (name, list, layouts) in [("organ", &organ, &organ_layouts), ("generic", &generic, &vec![])] {
        for (place, size, pane) in [("fantom-part-edit", FANTOM, true), ("desktop-part-edit", DESKTOP, true), ("desktop-window", DESKTOP, false)] {
            let (s, _p) = open(list, layouts.clone(), size, pane);
            assert_eq!(s.ui.global::<GridState>().get_layout() == 2, pane, "{name} {place}");
            png(&s, &format!("tab-placement-{name}-{place}"));
        }
    }
}

/// A layout of three levels over `five_pages`: the operators' page holds two groups of four operators, each operator a
/// page of its four controls; the other pages are pages of elements. Its pages at the left, their tabs along the bottom,
/// the third level at the right.
fn three_levels(list: &serde_json::Value) -> String {
    three_levels_placed(list, json!([{"placement": "left"}, {"placement": "bottom"}, {"placement": "right"}]))
}

/// The same pages with the `tabs` block's levels given.
fn three_levels_placed(list: &serde_json::Value, levels: serde_json::Value) -> String {
    let ps = list["parameters"].as_array().unwrap();
    let knobs = |module: &str| -> Vec<serde_json::Value> { ps.iter().filter(|q| q["module"] == module).map(|q| json!({"element": "knob", "label": q["name"], "parameter": {"id": q["id"]}})).collect() };
    let op = |n: u32| json!({"id": format!("op{n}"), "title": format!("Operator {n}"), "elements": knobs(&format!("Operators/Operator {n}"))});
    let mut pages = vec![json!({"id": "ops", "title": "Operators", "pages": [
        {"id": "a", "title": "Operators 1-4", "pages": (1..=4).map(op).collect::<Vec<_>>()},
        {"id": "b", "title": "Operators 5-8", "pages": (5..=8).map(op).collect::<Vec<_>>()}]})];
    for name in ["Filter", "Amp", "Voicing", "Global"] {
        pages.push(json!({"id": name, "title": name, "elements": knobs(name)}));
    }
    json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 200, "height": 100}},
        "tabs": {"levels": levels}, "pages": pages}).to_string()
}

/// How many pixels of the selected tab's fill lie in the window's box (logical).
fn selected_box(s: &Screen, x0: f32, x1: f32, y0: f32, y1: f32) -> usize {
    let k = s.w as f32 / s.ui.window().size().to_logical(s.ui.window().scale_factor()).width;
    let on = s.ui.global::<Theme>().get_tab_on();
    let xs = ((x0 * k).max(0.) as usize)..((x1 * k) as usize).min(s.w);
    ((y0 * k).max(0.) as usize..((y1 * k) as usize).min(s.h))
        .flat_map(|y| xs.clone().map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let p = s.pixels[y * s.w + x];
            (p.r, p.g, p.b) == (on.red(), on.green(), on.blue())
        })
        .count()
}

// A layout's own placements, over the person's setting (each of them): the pages a
// rail at the left, their tabs a strip along the bottom, the third level a rail at the right, each with its selected tab
// drawn there, the tiles between them. Without touch: the dial goes from the pages' rail (before the tiles) through the
// tiles to the third level's rail and then the tabs' strip (after them); a press opens; the arrows leave the tiles to the
// side's row and come back; the page keys step every page of the last level. By touch: the right rail's tab opens its page.
#[test]
fn a_layout_places_its_own_tabs_on_three_sides() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let list = super::tabs::five_pages();
    for size in [FANTOM, DESKTOP] {
        let (mut s, mut p) = open(&list, vec![three_levels(&list)], size, false);
        let ui = s.ui.clone_strong();
        let g = ui.global::<GridState>();
        let names = |m: slint::ModelRc<slint::SharedString>| m.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(names(g.get_pages()), ["Operators", "Filter", "Amp", "Voicing", "Global"], "{size:?}");
        assert_eq!(names(g.get_tabs()), ["Operators 1-4", "Operators 5-8"]);
        assert_eq!(names(g.get_subs()), ["Operator 1", "Operator 2", "Operator 3", "Operator 4"]);
        assert_eq!((ui.get_grid_page_side(), ui.get_grid_tab_side(), ui.get_grid_sub_side()), (1, 2, 3), "{size:?}: left, bottom, right as declared");
        // The person's Tab placement setting does not move them (the owner's precedence, RFC 0051 open question 1).
        for setting in [TabPlacement::Top, TabPlacement::Side, TabPlacement::Bottom, TabPlacement::Auto] {
            ui.global::<Theme>().set_tab_placement_setting(setting);
            s.frame();
            p.shown();
            s.frame();
            assert_eq!((ui.get_grid_page_side(), ui.get_grid_tab_side(), ui.get_grid_sub_side()), (1, 2, 3), "{size:?}: the layout's own placement over {setting:?}");
        }
        let (x0, w, top, bottom, rail, band) = (ui.get_grid_x(), ui.get_grid_width(), ui.get_content_top(), ui.get_content_bottom(), g.get_rail(), strip(&ui));
        assert!(selected_box(&s, x0, x0 + rail, top, bottom - band) > 50, "{size:?}: the selected page at the left");
        assert!(selected_box(&s, x0 + w - rail, x0 + w, top, bottom - band) > 50, "{size:?}: the selected operator at the right");
        assert!(selected_box(&s, x0 + rail + 1., x0 + w - rail - 1., bottom - band, bottom) > 50, "{size:?}: the selected group along the bottom");
        assert!(g.get_view_width() + 2. * rail <= w && g.get_view_height() + band <= bottom - top, "{size:?}: the tiles between them");
        png(&s, &format!("layout-tabs-{}", if size == FANTOM { "fantom" } else { "desktop" }));
        // The dial: the pages' rail is before the tiles, the third level's rail and the tabs' strip after them.
        let n = g.get_tiles().row_count();
        assert_eq!(n, 4, "Operator 1's four controls");
        p.act(Action::Move { pane: None, by: 1 });
        p.act(Action::Move { pane: None, by: -1 });
        assert_eq!(on(&ui), On::Page(0), "{size:?}: back from the first tile: the pages' rail, on the page shown");
        assert!(p.at_top());
        p.act(Action::Move { pane: None, by: 5 + n as i32 });
        assert_eq!(on(&ui), On::Sub(0), "{size:?}: past the pages and the tiles: the third level's rail, on the one shown");
        p.act(Action::Move { pane: None, by: 2 });
        p.act(Action::Confirm(None));
        assert_eq!((g.get_tab(), g.get_sub(), on(&ui)), (0, 2, On::Sub(2)), "a press opens Operator 3, the cursor stays");
        assert_eq!(g.get_tiles().row_data(0).unwrap().name.as_str(), "Level", "its controls");
        p.act(Action::Move { pane: None, by: 2 });
        assert_eq!(on(&ui), On::Tab(0), "{size:?}: past the third level: the tabs' strip");
        p.act(Action::Move { pane: None, by: 1 });
        p.act(Action::Confirm(None));
        assert_eq!((g.get_page(), g.get_tab(), g.get_sub()), (0, 1, 0), "the second group opens on its first, Operator 5");
        assert_eq!(names(g.get_subs()), ["Operator 5", "Operator 6", "Operator 7", "Operator 8"]);
        // The arrows: off the tiles' edge to the row on that side, and back toward the tiles.
        p.act(Action::Arrow { dx: 0, dy: -1 });
        assert!(matches!(on(&ui), On::Tile(_)), "{size:?}: up from the strip along the bottom: the tiles");
        let until_off = |p: &mut crate::params::Screen, dx: i32, dy: i32| {
            for _ in 0..40 {
                p.act(Action::Arrow { dx, dy });
                if !matches!(on(&ui), On::Tile(_)) {
                    break;
                }
            }
        };
        until_off(&mut p, -1, 0);
        assert_eq!(on(&ui), On::Page(0), "{size:?}: left off the tiles: the pages' rail");
        p.act(Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(on(&ui), On::Page(1), "down the rail");
        p.act(Action::Arrow { dx: 1, dy: 0 });
        assert_eq!(on(&ui), On::Tile(0), "right, toward the tiles");
        until_off(&mut p, 1, 0);
        assert_eq!(on(&ui), On::Sub(0), "{size:?}: right off the tiles: the third level's rail");
        p.act(Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(on(&ui), On::Sub(1), "down the right rail");
        p.act(Action::Arrow { dx: -1, dy: 0 });
        assert!(matches!(on(&ui), On::Tile(_)), "left, toward the tiles");
        until_off(&mut p, 0, 1);
        assert_eq!(on(&ui), On::Tab(1), "{size:?}: down off the tiles: the tabs' strip");
        // The page keys step every page of the last level, across the groups.
        p.act(Action::Page(1));
        assert_eq!((g.get_tab(), g.get_sub()), (1, 1), "Operator 6");
        p.act(Action::Page(-2));
        assert_eq!((g.get_tab(), g.get_sub()), (0, 3), "back over the group's edge: Operator 4");
        // Touch: the right rail's tab.
        let picked: std::rc::Rc<std::cell::RefCell<Vec<i32>>> = Default::default();
        let l = picked.clone();
        g.on_show_sub(move |i| l.borrow_mut().push(i));
        let position = slint::LogicalPosition::new(x0 + w - rail / 2., (top + bottom - band) / 2.);
        ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        ui.window().dispatch_event(WindowEvent::PointerExited);
        let tapped = picked.borrow().clone();
        assert!(matches!(tapped.as_slice(), [i] if (0..4).contains(i)), "{size:?}: a touch on the right rail picks its tab: {tapped:?}");
        p.show_sub(tapped[0]);
        s.frame();
        assert_eq!(g.get_sub(), tapped[0]);
    }
}

// A page with no control to put the cursor on (labels only) between levels on three sides: every row is still reached
// without touch, by the dial in reading order both ways and by the arrows in a round, also from no cursor.
#[test]
fn rows_on_every_side_are_reached_over_a_page_without_controls() {
    let list = super::tabs::five_pages();
    let text = |id: &str| json!({"id": id, "title": id, "elements": [{"element": "label", "text": id}]});
    let layout = |levels: serde_json::Value| {
        json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 200, "height": 100}}, "tabs": {"levels": levels},
            "pages": [{"id": "about", "title": "About", "pages": [{"id": "a", "title": "A", "pages": [text("One"), text("Two")]}, text("B")]}, text("Help")]})
        .to_string()
    };
    let (s, mut p) = open(&list, vec![layout(json!([{"placement": "left"}, {"placement": "bottom"}, {"placement": "right"}]))], FANTOM, false);
    let ui = s.ui.clone_strong();
    assert_eq!((ui.get_grid_page_side(), ui.get_grid_tab_side(), ui.get_grid_sub_side()), (1, 2, 3));
    assert_eq!(ui.global::<GridState>().get_tiles().row_count(), 0, "nothing on the page takes the cursor");
    let mut walk = |action: fn(i32) -> Action, by: &[i32]| -> Vec<On> {
        by.iter()
            .map(|&b| {
                p.act(action(b));
                on(&ui)
            })
            .collect()
    };
    let dial = |by| Action::Move { pane: None, by };
    assert_eq!(walk(dial, &[1, 1, 1, 1, 1, 1, 1]), [On::Page(0), On::Page(1), On::Sub(0), On::Sub(1), On::Tab(0), On::Tab(1), On::Tab(1)], "the dial on, from no cursor");
    assert_eq!(walk(dial, &[-1, -1, -1, -1]), [On::Tab(0), On::Sub(0), On::Page(0), On::Page(0)], "and back");
    let across = |dx| Action::Arrow { dx, dy: 0 };
    let down = |dy| Action::Arrow { dx: 0, dy };
    assert_eq!(walk(across, &[1]), [On::Tab(0)], "the arrows: from the left rail");
    assert_eq!(walk(down, &[-1]), [On::Sub(0)], "from the strip along the bottom");
    assert_eq!(walk(across, &[-1]), [On::Page(0)], "from the right rail");
    p.act(Action::Cancel(None));
    assert_eq!(on(&ui), On::Nothing);
    p.act(Action::Arrow { dx: 0, dy: 1 });
    assert_eq!(on(&ui), On::Page(0), "an arrow from no cursor");
    // Every level on one side: the arrow toward the page has nowhere to go and stays.
    let (s, mut p) = open(&list, vec![layout(json!([{"placement": "bottom"}]))], FANTOM, false);
    p.act(Action::Move { pane: None, by: 1 });
    assert_eq!(on(&s.ui), On::Sub(0), "the innermost strip");
    p.act(Action::Arrow { dx: 0, dy: -1 });
    assert_eq!(on(&s.ui), On::Sub(0));
}

// Pictures in the segmented style too (the keyboard's theme draws folder tabs: the rail at the right reaching left, to the
// page), at both sizes.
#[test]
fn layout_tab_pictures_in_the_segmented_style() {
    let list = super::tabs::five_pages();
    for (name, size) in [("fantom", FANTOM), ("desktop", DESKTOP)] {
        let (mut s, mut p) = open(&list, vec![three_levels(&list)], size, false);
        s.ui.global::<Theme>().set_tabs(crate::TabStyle::Segmented);
        s.frame();
        p.shown();
        s.frame();
        png(&s, &format!("layout-tabs-{name}-segmented"));
    }
}

// A level whose side does not fit the surface goes where the host puts it: in a window too narrow for rails at their
// theme width, the pages' rail and the third level's take the host's placement (the third level the tabs' side, as a level
// left to the host does), the strip along the bottom stays.
#[test]
fn a_level_that_does_not_fit_is_placed_by_the_host() {
    let list = super::tabs::five_pages();
    let (probe, _) = open(&list, vec![three_levels(&list)], DESKTOP, false);
    let t = probe.ui.global::<Theme>();
    assert_eq!(probe.ui.get_grid_page_side(), 1, "wide enough: the rail as declared");
    let narrow = (t.get_rail_width() / t.get_side_share()) as usize - 40;
    let (s, _p) = open(&list, vec![three_levels(&list)], (narrow, 700, 1.), false);
    let ui = s.ui.clone_strong();
    let host = ui.global::<GridState>().get_layout();
    assert_eq!((ui.get_grid_page_side(), ui.get_grid_tab_side(), ui.get_grid_sub_side()), (host, 2, 2), "{narrow} wide: the rails fall back");
    png(&s, "layout-tabs-narrow");
}

// The half-the-surface rule counts every level a declaration puts on a side, those that inherit it too: one level placed
// on top with two under it (three rows) on a surface where one row fits and three would leave the tiles less than half
// its height goes to the host's placement, all three levels with it.
#[test]
fn levels_that_inherit_a_side_count_toward_its_fit() {
    let list = super::tabs::five_pages();
    let top = three_levels_placed(&list, json!([{"placement": "top"}]));
    let (probe, _) = open(&list, vec![top.clone()], DESKTOP, false);
    let t = probe.ui.global::<Theme>();
    let (row, margin) = (t.get_touch() + t.get_gap(), t.get_margin());
    let chrome = DESKTOP.1 as f32 - (probe.ui.get_content_bottom() - probe.ui.get_content_top());
    // A grid between what one row and what three rows need to keep half of it.
    let grid = 2. * (2. * row + 2. * margin) + row;
    let (s, _p) = open(&list, vec![top], (DESKTOP.0, (grid + chrome) as usize, 1.), false);
    let ui = s.ui.clone_strong();
    let host = ui.global::<GridState>().get_layout();
    assert_ne!(host, 0, "a wide short window: the host's choice is rails");
    assert_eq!((ui.get_grid_page_side(), ui.get_grid_tab_side(), ui.get_grid_sub_side()), (host, host, host), "three rows on top do not fit: the host's placement");
    png(&s, "layout-tabs-short");
}

/// FM's envelope widget reached by the dial and the knobs only: every operator's eight envelope parameters change
/// through its stops. Needs FM's layout and parameters (FMSHOTS_IN, the folder fmshots reads); skipped without them.
#[cfg(feature = "widgets")]
#[test]
fn fm_envelopes_are_all_reachable_without_touch() {
    let Some(input) = std::env::var_os("FMSHOTS_IN") else { return };
    let input = std::path::PathBuf::from(input);
    let mut params: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(input.join("params.json")).unwrap()).unwrap();
    for p in params["parameters"].as_array_mut().unwrap() {
        if let Some(id) = p["fieldId"].as_u64() {
            let name = ["algorithm", "feedback", "operatorLevel", "ratio", "fine", "detune", "fixed"].get((id as usize).wrapping_sub(96)).copied().unwrap_or("");
            p["field"] = json!(name);
        }
    }
    let folder = input.join("Layouts");
    let layouts = vec![std::fs::read_to_string(folder.join("fm-compact.json")).unwrap()];
    fit_to_window();
    crate::widgets::reset();
    let mut s = Screen::sized(1280, 720);
    theme::apply(&s.ui, &theme::chosen(&theme::Places::default(), "oscairn-block", ""));
    s.set_scale(1.55);
    s.ui.set_screen(7);
    set_title(&s.ui, &["Part 1", "FM"]);
    in_part_edit(&mut s, true);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "Oscairn FM");
    p.set_plugin("org.oscairn.fm", "0.6.7", Some(folder.clone()));
    p.set_layouts(layouts);
    p.shown();
    std::mem::take(&mut p.out);
    p.reply(Request::List, Ok(params.clone()));
    let values: Vec<serde_json::Value> = params["parameters"].as_array().unwrap().iter().map(|q| json!({"node": 2, "param": q["id"], "value": q["defaultValue"]})).collect();
    p.reply(Request::Values, Ok(json!({ "values": values })));
    let text = |_: u32, v: f64| format!("{v}");
    for _ in 0..30 {
        while crate::widgets::idle() {}
        s.frame();
        p.shown();
        answer(&mut p, &text);
        s.frame();
    }
    let cursor = |s: &Screen| s.ui.global::<GridState>().get_tiles().iter().find(|t| t.cursor).map(|t| t.name.to_string());
    let mut checked = 0;
    for op in 0..8u32 {
        // the dial to the operator's chip
        for _ in 0..80 {
            if cursor(&s).as_deref() == Some(&format!("Operator {} envelope", op + 1)) { break; }
            p.act(crate::nav::Action::Move { pane: None, by: 1 });
            s.frame();
        }
        assert_eq!(cursor(&s).as_deref(), Some(format!("Operator {} envelope", op + 1).as_str()));
        // k: attack time, attack level, decay 1 time, level, decay 2 time, level, release time, level
        for k in 0..8u32 {
            let id = 1000 + 100 * op + [58, 54, 59, 55, 60, 56, 61, 57][k as usize];
            let default = params["parameters"].as_array().unwrap().iter().find(|q| q["id"] == id).unwrap()["defaultValue"].as_f64().unwrap();
            let by = if default >= 90. { -5 } else { 5 };
            p.out.clear();
            p.act(crate::nav::Action::Move { pane: Some(1), by });
            let set: Vec<(u64, f64)> = p.out.iter().filter(|o| o.1 == "params.set").flat_map(|o| o.2["values"].as_array().unwrap().clone()).map(|v| (v["param"].as_u64().unwrap(), v["value"].as_f64().unwrap())).collect();
            assert_eq!(set, vec![(u64::from(id), default + f64::from(by))], "operator {} parameter {k}", op + 1);
            checked += 1;
            // a press while the knob edits leaves the edit; the next is the widget's activate: it arms the next parameter
            for _ in 0..if k == 0 { 1 } else { 2 } {
                p.act(crate::nav::Action::Confirm(None));
            }
        }
        p.act(crate::nav::Action::Cancel(None));
    }
    assert_eq!(checked, 64);
    println!("REACH all {checked} envelope parameters changed by the dial and knobs alone");
}
