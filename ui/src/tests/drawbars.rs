// SPDX-License-Identifier: AGPL-3.0-or-later
//! A layout file's `drawbar` (docs/layout-file.md, #545): the organ's drawbars as vertical drawbars, pulled down for
//! more, laid out and touched at the FANTOM's size and on the desktop; and the hollow handle of a physical control
//! waiting to pick a parameter up, on every kind of control, on a layout page and on the generated list.
//!
//! `ui/tests/fixtures/organ-layout.json` and `organ-layout-compact.json` are copies of oscairn/organ's
//! `Layouts/organ.json` and `Layouts/organ-compact.json`; the parameters are its `params.list` (docs/parameters.md).

use super::*;
use crate::params::Request;

fn param(id: u32, name: &str, min: f64, max: f64, default: f64, stepped: bool) -> serde_json::Value {
    json!({"id": id, "name": name, "module": "", "minimum": min, "maximum": max, "defaultValue": default, "stepped": stepped, "flags": 0, "widget": "auto", "priority": 0, "group": 0})
}

pub(super) const FOOTAGES: [&str; 9] = ["16'", "5 1/3'", "8'", "4'", "2 2/3'", "2'", "1 3/5'", "1 1/3'", "1'"];

/// The organ's `params.list`: ids, names, ranges, defaults and steps as docs/parameters.md lists them.
fn organ() -> serde_json::Value {
    let mut p: Vec<serde_json::Value> = FOOTAGES.iter().enumerate().map(|(i, f)| param(i as u32, &format!("Drawbar {f}"), 0., 8., 8., true)).collect();
    for (id, name, min, max, default, stepped) in [
        (9, "Percussion", 0., 1., 0., true),
        (10, "Percussion Harmonic", 0., 1., 0., true),
        (11, "Percussion Decay", 0., 1., 0., true),
        (12, "Percussion Level", 0., 1., 0., true),
        (13, "Percussion Trigger", 0., 1., 0., true),
        (14, "Vibrato/Chorus", 0., 7., 0., true),
        (15, "Volume", 0., 1., 0.7, false),
        (16, "Percussion Source", 0., 1., 0., true),
        (17, "Key Click", 0., 10., 3., true),
        (18, "Generator Type", 0., 1., 0., true),
        (19, "Voicing", 0., 1., 0., true),
        (20, "Out of Range", 0., 1., 0., true),
        (21, "Robbing Depth", -12., 0., -9., false),
        (22, "Percussion 1' Cancel", 0., 1., 1., true),
        (23, "Percussion Drawbar Drop", -6., 0., -3., false),
        (24, "Tonewheel Model", 0., 63., 0., true),
    ] {
        p.push(param(id, name, min, max, default, stepped));
    }
    json!({ "parameters": p })
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
}

fn layouts() -> Vec<String> {
    vec![fixture("organ-layout.json"), fixture("organ-layout-compact.json")]
}

/// The organ's page opened on `layouts` (none: the generated list), drawbars at 8 8 6 0 0 0 0 0 0 (a classic 886).
fn open(s: &mut Screen, layouts: Vec<String>) -> crate::params::Screen {
    s.ui.set_screen(7);
    app_theme(s);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(5, "Organ");
    p.set_layouts(layouts);
    p.shown();
    p.out.clear();
    p.reply(Request::List, Ok(organ()));
    let values: Vec<serde_json::Value> = [8., 8., 6., 0., 0., 0., 0., 0., 0.].iter().enumerate().map(|(i, v)| json!({"node": 5, "param": i, "value": v})).collect();
    p.reply(Request::Values, Ok(json!({ "values": values })));
    s.frame();
    p.shown();
    s.frame();
    p
}

fn tiles(ui: &Shell) -> Vec<crate::GridTile> {
    ui.global::<crate::GridState>().get_tiles().iter().collect()
}

fn tile(ui: &Shell, name: &str) -> crate::GridTile {
    tiles(ui).into_iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no tile {name}"))
}

/// The engine's `controllers` notification with these waiting `(node, param, position)`.
fn waiting(list: &[(u64, u32, f64)]) -> serde_json::Value {
    let w: Vec<serde_json::Value> = list.iter().enumerate().map(|(i, &(node, param, position))| json!({"control": format!("fader:{}", i + 1), "kind": "parameter", "node": node, "param": param, "id": 0, "position": position})).collect();
    json!({"positions": [], "touched": "fader:1", "touches": 1, "navigation": {}, "waiting": w})
}

/// What a touch on the grid says: each grab and drag (`tile`, value).
type Touches = std::rc::Rc<std::cell::RefCell<Vec<(&'static str, i32, f32)>>>;

fn listen(ui: &Shell) -> Touches {
    let log: Touches = Default::default();
    let g = ui.global::<crate::GridState>();
    let l = log.clone();
    g.on_grab(move |t, _| l.borrow_mut().push(("grab", t, 0.)));
    let l = log.clone();
    g.on_drag(move |t, _, n| l.borrow_mut().push(("drag", t, n)));
    log
}

fn pointer(ui: &Shell, kind: &str, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(match kind {
        "down" => WindowEvent::PointerPressed { position, button },
        "move" => WindowEvent::PointerMoved { position },
        _ => WindowEvent::PointerReleased { position, button },
    });
    if kind == "up" {
        ui.window().dispatch_event(WindowEvent::PointerExited);
    }
}

/// Where the tiles' area is in the window (logical pixels): the top left of the first drawbar, found by touching the
/// window: a coarse sweep until it grabs, then each edge halved down to a quarter pixel.
fn area_origin(ui: &Shell, log: &Touches, w: f32, h: f32) -> (f32, f32) {
    let hits = |x: f32, y: f32| {
        log.borrow_mut().clear();
        pointer(ui, "down", x, y);
        pointer(ui, "up", x, y);
        log.borrow().contains(&("grab", 0, 0.))
    };
    let step = 8.;
    let mut hit = None;
    'sweep: for j in 0..(h / step) as usize {
        for i in 0..(w / step) as usize {
            if hits(i as f32 * step, j as f32 * step) {
                hit = Some((i as f32 * step, j as f32 * step));
                break 'sweep;
            }
        }
    }
    let (hx, hy) = hit.expect("the first drawbar takes a touch");
    // The edge between a miss at `out` and a hit at `inside`.
    let edge = |mut out: f32, mut inside: f32, at: &dyn Fn(f32) -> bool| {
        while (inside - out).abs() > 0.25 {
            let mid = (out + inside) / 2.;
            if at(mid) { inside = mid } else { out = mid }
        }
        inside
    };
    (edge(hx - step, hx, &|x| hits(x, hy + step)), edge(hy - step, hy, &|y| hits(hx + step, y)))
}

/// The drawbar's column: its top in the tile and its length (Tile in slint/grid.slint: the name line, the bar, the value).
fn column(ui: &Shell, t: &crate::GridTile) -> (f32, f32) {
    let theme = ui.global::<crate::Theme>();
    let top = theme.get_pad_narrow() * 2. + theme.get_small() + theme.get_pad_tight();
    let foot = theme.get_small() * 1.5 + theme.get_pad_narrow();
    (top, t.h - top - theme.get_pad() - foot)
}

// The organ's main page at the keyboard's size (1280x720 at 1.55: the compact file) and in desktop windows (the full file):
// nine drawbars side by side, each a column taller than wide named by its footage, the page fitting the view; a touch
// pulled down raises a drawbar, its top 0 and its bottom the most.
#[test]
fn the_organs_drawbars_stand_upright_and_pull_down_for_more() {
    fit_to_window();
    for (w, h, scale, name) in [(1280, 720, 1.55, "organ-drawbars-fantom"), (1280, 720, 1., "organ-drawbars-desktop"), (1920, 1080, 1., "organ-drawbars-desktop-large")] {
        let mut s = Screen::sized(w, h);
        let ui = &s.ui.clone_strong();
        if scale != 1. {
            s.set_scale(scale);
        }
        let mut p = open(&mut s, layouts());
        p.shown();
        s.frame();
        let t = tiles(ui);
        let bars: Vec<&crate::GridTile> = t.iter().filter(|t| t.kind == crate::grid::Control::Drawbar as i32).collect();
        assert_eq!(bars.iter().map(|t| t.name.to_string()).collect::<Vec<_>>(), FOOTAGES, "{name}: the nine drawbars, 16' first");
        for (k, b) in bars.iter().enumerate() {
            assert!(b.h > 1.9 * b.w, "{name}: {} is a column, {} by {}", b.name, b.w, b.h);
            assert!(b.y == 0. && (b.w - bars[0].w).abs() < 0.5 && (k == 0 || (b.x - bars[k - 1].x - bars[k - 1].w).abs() < 0.5), "{name}: side by side, the same width");
            assert!(column(ui, b).1 >= 2. * crate::grid::TILE / 3., "{name}: the column is long enough to pull: {:?}", column(ui, b));
        }
        let g = ui.global::<crate::GridState>();
        let bottom = t.iter().map(|t| t.y + t.h).fold(0., f32::max);
        assert!(bottom <= g.get_view_height() + 0.5, "{name}: the page fits the view, {bottom} in {}", g.get_view_height());
        assert!(t.iter().filter(|t| t.y >= bars[0].h - 0.5).count() == 10, "{name}: the percussion switches and the generator row under the drawbars");
        png(&s, name);

        // Touch: find the area, then pull the 8' drawbar from its top to its bottom.
        let log = listen(ui);
        let (lw, lh) = (w as f32 / scale, h as f32 / scale);
        let (ox, oy) = area_origin(ui, &log, lw / 3., lh * 0.6);
        let b = bars[2];
        let (top, along) = column(ui, b);
        let x = ox + b.x + b.w / 2.;
        let pull = |to: f32| {
            log.borrow_mut().clear();
            pointer(ui, "down", x, oy + b.y + b.h / 2.);
            pointer(ui, "move", x, oy + b.y + to);
            pointer(ui, "up", x, oy + b.y + to);
            let l = log.borrow();
            assert!(l.first() == Some(&("grab", 2, 0.)), "{name}: the 8' drawbar takes the touch: {l:?}");
            l.iter().rev().find(|e| e.0 == "drag").map(|e| e.2).expect("a drag")
        };
        assert_eq!(pull(1.), 0., "{name}: at the top, 0");
        assert_eq!(pull(b.h - 1.), 1., "{name}: at the bottom, the most");
        let quarter = pull(top + along / 4.);
        let three = pull(top + along * 3. / 4.);
        assert!((quarter - 0.25).abs() < 0.03 && (three - 0.75).abs() < 0.03, "{name}: down is more, along the column: {quarter} {three}");
    }
}

// A physical control waiting to pick a parameter up: a hollow handle at the control's position on the parameter's tile, for
// a drawbar, a knob, a switch and a dropdown; another plugin's parameters show none; at pickup (the engine no longer lists
// it) the handle goes. Pictures of the organ page with two drawbars waiting, at the keyboard's size and on the desktop.
#[test]
fn a_hollow_handle_shows_where_the_control_waits_and_goes_at_pickup() {
    fit_to_window();
    for (scale, name) in [(1.55, "organ-ghosts-fantom"), (1., "organ-ghosts-desktop")] {
        let mut s = Screen::new();
        let ui = &s.ui.clone_strong();
        if scale != 1. {
            s.set_scale(scale);
        }
        let mut p = open(&mut s, layouts());
        p.shown();
        s.frame();
        let log = listen(ui);
        let (ox, oy) = area_origin(ui, &log, 1280. / scale / 3., 720. / scale * 0.6);
        // 8' at 6 (0.75), its fader at the bottom quarter's top (0.25); 4' at 0, its fader at 0.6; Percussion, Vibrato/Chorus
        // and Volume each waiting too; a parameter of another node.
        p.controllers(&waiting(&[(5, 2, 0.25), (5, 3, 0.6), (5, 9, 0.9), (5, 14, 0.5), (5, 15, 0.2), (9, 0, 0.5)]), true);
        p.settle();
        let ghost = |n: &str| tile(ui, n).ghost;
        assert_eq!((ghost("8'"), ghost("4'"), ghost("Percussion"), ghost("Vibrato/Chorus"), ghost("Volume")), (0.25, 0.6, 0.9, 0.5, 0.2), "{name}: a drawbar, a switch, a dropdown, a knob");
        assert!(["16'", "5 1/3'", "2'", "Key Click", "Generator"].iter().all(|n| ghost(n) < 0.), "{name}: the others, and the other node's parameter 0 (16' here), show none");
        s.frame();
        png(&s, &format!("{name}-all"));
        // The two drawbars only, for the picture.
        p.controllers(&waiting(&[(5, 2, 0.25), (5, 3, 0.6)]), true);
        p.settle();
        s.frame();
        png(&s, name);
        // Pickup on 4': the engine lists 8' alone; 4''s handle goes, and the repaint is 4''s column alone.
        p.controllers(&waiting(&[(5, 2, 0.25)]), true);
        p.settle();
        assert_eq!((ghost("8'"), ghost("4'")), (0.25, -1.), "{name}: 4' picked up");
        let gone = s.frame().expect("the handle's place repaints");
        let four = tile(ui, "4'");
        let (gx, gw) = (gone.0 as f32 / scale, gone.2 as f32 / scale);
        assert!(gx >= ox + four.x - 2. && gx + gw <= ox + four.x + four.w + 2., "{name}: within 4''s column: {gone:?} {gx} {gw} {ox} {} {}", four.x, four.w);
        // Where the handle is drawn: on 8''s column, a quarter of the way down (a drawbar's 0 is at its top).
        p.controllers(&waiting(&[]), true);
        p.settle();
        s.frame();
        assert!(tiles(ui).iter().all(|t| t.ghost < 0.), "{name}: all picked up, no handle");
        let eight = tile(ui, "8'");
        let (top, along) = column(ui, &eight);
        for at in [0.25f32, 0.75] {
            p.controllers(&waiting(&[(5, 2, at as f64)]), true);
            p.settle();
            // The pixels the handle changed (the tile repaints whole: compare the pictures).
            let before = s.pixels.clone();
            s.frame().expect("the handle is drawn");
            let changed: Vec<(usize, usize)> = (0..s.h).flat_map(|y| (0..s.w).map(move |x| (x, y))).filter(|&(x, y)| s.pixels[y * s.w + x] != before[y * s.w + x]).collect();
            assert!(!changed.is_empty(), "{name}: the handle is drawn");
            let span = |f: fn(&(usize, usize)) -> usize| (changed.iter().map(f).min().unwrap() as f32, changed.iter().map(f).max().unwrap() as f32);
            let ((x0, x1), (y0, y1)) = (span(|p| p.0), span(|p| p.1));
            let (cx, cy) = ((x0 + x1) / 2. / scale, (y0 + y1) / 2. / scale);
            assert!((cx - (ox + eight.x + eight.w / 2.)).abs() < 2., "{name}: on 8''s column: {cx}");
            assert!((cy - (oy + eight.y + top + at * along)).abs() < 3., "{name}: {at} of the way down: {cy} for {}", oy + eight.y + top + at * along);
            p.controllers(&waiting(&[]), true);
            p.settle();
            s.frame();
        }
    }
}

// The handle on a slider (a layout's `slider`) and on the generated page's list rows.
#[test]
fn a_hollow_handle_shows_on_a_slider_and_on_the_generated_list() {
    fit_to_window();
    let mut s = Screen::new();
    let ui = &s.ui.clone_strong();
    let mut p = super::plugin_layout::open(&mut s, vec![super::plugin_layout::full()]);
    p.controllers(&waiting(&[(2, 3, 0.3)]), true);
    p.settle();
    let cutoff = tiles(ui).into_iter().find(|t| t.name == "Cutoff").expect("the slider");
    assert_eq!((cutoff.kind, cutoff.ghost), (crate::grid::Control::Slider as i32, 0.3));
    s.frame();
    png(&s, "ghost-slider");
    drop(p);

    let mut p = open(&mut s, vec![]);
    assert!(ui.global::<crate::GridState>().get_list_rows(), "no layout: the generated list");
    p.controllers(&waiting(&[(5, 1, 0.25), (5, 15, 0.2)]), true);
    p.settle();
    s.frame();
    let rows = tiles(ui);
    let ghost = |n: &str| rows.iter().find(|t| t.name == n).unwrap_or_else(|| panic!("no row {n}: {:?}", rows.iter().map(|t| t.name.to_string()).collect::<Vec<_>>())).ghost;
    assert_eq!((ghost("Drawbar 5 1/3'"), ghost("Volume"), ghost("Percussion")), (0.25, 0.2, -1.));
    png(&s, "ghost-list");
    at_fantom_scale(&mut s, "ghost-list", || p.shown());
    // Off screen, the page keeps what waits and draws nothing until it is shown again.
    p.controllers(&waiting(&[]), false);
    assert!(tiles(ui).iter().any(|t| t.ghost >= 0.), "not repainted while hidden");
    p.shown();
    assert!(tiles(ui).iter().all(|t| t.ghost < 0.), "shown again: as the engine said");
}
