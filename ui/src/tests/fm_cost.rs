// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the FM page costs (#289): the engine-like eight-operator plugin with every parameter, at the keyboard's
//! 1280x720 at scale 1.55: the rows the page puts on the screen, the requests it sends opening, at rest and per change,
//! and the time of a frame while one knob moves. Headless, in the software renderer.

use super::fm_table::{self, ENGINE};
use super::shots::*;
use super::*;
use crate::params::Request;
use std::time::Instant;

pub(super) struct Cost {
    pub s: Screen,
    pub p: crate::params::Screen,
    pub texts_at_open: usize,
    pub open_ms: f64,
}

fn answer(p: &mut crate::params::Screen, texts: &mut usize) {
    for _ in 0..400 {
        let out = std::mem::take(&mut p.out);
        if out.is_empty() {
            return;
        }
        for (r, _, _) in out {
            if let Request::Text(id, bits) = r {
                *texts += 1;
                p.reply(Request::Text(id, bits), Ok(json!({"text": fm_table::text(id, f64::from_bits(bits))})));
            }
        }
    }
}

/// The page opened as the shell opens it, every request counted.
pub(super) fn open() -> Cost {
    fit_to_window();
    let mut s = Screen::sized(1280, 720);
    s.set_scale(1.55);
    s.frame();
    s.ui.set_screen(7);
    let start = Instant::now();
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "Synth");
    p.shown();
    sent(&mut p.out);
    let mut texts = 0;
    p.reply(Request::List, Ok(fm_table::list(ENGINE)));
    let values: Vec<serde_json::Value> = fm_table::values(ENGINE).iter().map(|(id, v)| json!({"node": 2, "param": id, "value": v})).collect();
    answer(&mut p, &mut texts);
    p.reply(Request::Values, Ok(json!({ "values": values })));
    answer(&mut p, &mut texts);
    s.frame();
    p.shown();
    answer(&mut p, &mut texts);
    s.frame();
    let open_ms = start.elapsed().as_secs_f64() * 1e3;
    Cost { s, p, texts_at_open: texts, open_ms }
}

/// The rows the page hands the screen: tiles, and the drawn parts of its panels.
pub(super) fn rows(ui: &Shell) -> (usize, usize) {
    let g = ui.global::<crate::GridState>();
    let tiles = g.get_tiles().row_count();
    let parts = panels(ui).iter().map(|q| q.shapes.row_count() + q.points.row_count() + q.labels.row_count() + q.boxes.row_count()).sum();
    (tiles, parts)
}

/// Where a model lives: it changes when the page sets a model anew instead of writing into its rows.
fn at<T: Clone + 'static>(m: &slint::ModelRc<T>) -> usize {
    m.as_any() as *const dyn std::any::Any as *const () as usize
}

// The page's costs, printed (cargo test --release fm_page_costs -- --nocapture) and held to bounds: opening asks the text of
// the values a tile spells out and of the values at, not of every value of every parameter (1162 requests before #289); a
// page at rest asks nothing and draws nothing; a value turned is one params.set and at most one params.text, written into
// the one tile's row and the drawn lists' rows (the models stay the same ones: set anew they rebuild every row and repaint
// the page); a text for a value nothing shows draws no frame.
#[test]
fn fm_page_costs() {
    let mut c = open();
    let (tiles, parts) = rows(&c.s.ui);
    println!("open: {:.0} ms, {} params.text asked, {} tiles, {} panel parts", c.open_ms, c.texts_at_open, tiles, parts);
    assert!(c.texts_at_open <= 600, "opening asked {} texts", c.texts_at_open);
    // At rest.
    c.s.frame();
    c.p.shown();
    c.s.frame();
    assert!(sent(&mut c.p.out).is_empty(), "at rest the page asks the engine nothing");
    c.p.shown();
    assert_eq!(c.s.frame(), None, "at rest the page draws nothing");
    let ui = c.s.ui.clone_strong();
    let g = ui.global::<crate::GridState>();
    // A text for a value no tile stands at: no frame.
    let hundred = fm_table::id(1, fm_table::FINE);
    c.p.reply(Request::Text(hundred, 77f64.to_bits()), Ok(json!({"text": "77"})));
    assert_eq!(c.s.frame(), None, "a text nothing shows draws no frame");
    // One knob, 60 values.
    let tile = g.get_tiles().iter().position(|t| t.kind == 1).expect("a knob");
    c.p.grab(tile as i32, 0);
    c.s.frame();
    sent(&mut c.p.out);
    let models = (at(&g.get_tiles()), at(&g.get_panels()), at(&g.get_tabs()), at(&g.get_pages()), at(&g.get_cards()));
    let (mut sets, mut asks, mut other) = (0, 0, 0);
    let (mut rust, mut frames) = (0., 0.);
    for k in 1..=60 {
        let t = Instant::now();
        c.p.drag(tile as i32, 0, 0.01 + 0.0161 * k as f32);
        rust += t.elapsed().as_secs_f64();
        let t = Instant::now();
        c.s.frame();
        frames += t.elapsed().as_secs_f64();
        for (m, _) in sent(&mut c.p.out) {
            match m {
                "params.set" => sets += 1,
                "params.text" => asks += 1,
                _ => other += 1,
            }
        }
    }
    c.p.release(tile as i32);
    println!("60 changes: {sets} params.set, {asks} params.text, {other} other; page update {:.2} ms, frame {:.2} ms each", rust / 60. * 1e3, frames / 60. * 1e3);
    assert_eq!((sets, other), (60, 0));
    assert!(asks <= 60, "{asks} texts for 60 changes");
    assert_eq!(models, (at(&g.get_tiles()), at(&g.get_panels()), at(&g.get_tabs()), at(&g.get_pages()), at(&g.get_cards())), "a change set a model anew");
}
