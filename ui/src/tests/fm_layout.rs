// SPDX-License-Identifier: AGPL-3.0-or-later
//! The FM plugin's own layout (oscairn/fm `Layouts/fm.json`, issue #431) drawn against the plugin's real parameter list,
//! at the FANTOM-07's window and scale (1280x720 at 1.55, the oscairn-block theme), with a patch that has levels and
//! envelopes of its own. The fixtures are recorded, so the test needs no network and no plugin:
//! `ui/tests/fixtures/fm-0.6.7-params.json` is FM 0.6.7's `params.list` (with its `oscairn.ui` hints: views, fields,
//! indexes, the algorithm table), `fm-layout.json` and `fm-layout-compact.json` are copies of the plugin's layout files.
//! The pictures are saved to target/screens (fm-layout-fantom-op1.png, -op3.png).

use super::shots::panels;
use super::*;
use crate::params::Request;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// A patch with every operator's level and envelope of its own (the defaults are all quiet).
fn patch(list: &serde_json::Value) -> Vec<serde_json::Value> {
    list["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| {
            let mut value = q["defaultValue"].as_f64().unwrap();
            if let Some((n, field)) = q["name"].as_str().and_then(|n| n.strip_prefix("op")).and_then(|r| r.split_once('.')) {
                if let Ok(n) = n.parse::<f64>() {
                    value = match field {
                        "level" => (99. - 9. * (n - 1.)).max(20.),
                        "eg_time_attack" => 4. + 7. * n,
                        "eg_time_decay1" => 12. + 5. * n,
                        "eg_time_decay2" => 36. - 3. * n,
                        "eg_time_release" => 18. + 9. * n,
                        "eg_level_decay1" => 90. - 6. * n,
                        "eg_level_decay2" => 70. - 5. * n,
                        _ => value,
                    };
                }
            }
            json!({"node": 2, "param": q["id"], "value": value})
        })
        .collect()
}

fn tiles(s: &Screen) -> Vec<crate::GridTile> {
    s.ui.global::<crate::GridState>().get_tiles().iter().collect()
}

#[test]
fn the_fm_plugins_layout_draws_at_the_fantom() {
    fit_to_window();
    let list: serde_json::Value = serde_json::from_str(&fixture("fm-0.6.7-params.json")).unwrap();
    let params = crate::grid::parse(&list);
    for file in ["fm-layout.json", "fm-layout-compact.json"] {
        crate::plugin_layout::parse(&fixture(file), &params).unwrap_or_else(|e| panic!("{file} does not read against the parameters: {e}"));
    }
    let mut s = Screen::new();
    s.ui.set_screen(7);
    app_theme(&s);
    theme::apply(&s.ui, &theme::chosen(&theme::Places::default(), "oscairn-block", ""));
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(2, "FM");
    p.set_layouts(vec![fixture("fm-layout-compact.json"), fixture("fm-layout.json")]);
    p.shown();
    std::mem::take(&mut p.out);
    p.reply(Request::List, Ok(list.clone()));
    p.reply(Request::Values, Ok(json!({"values": patch(&list)})));
    s.set_scale(1.55);
    s.frame();
    p.shown();
    s.frame();
    let pages: Vec<String> = s.ui.global::<crate::GridState>().get_pages().iter().map(|x| x.to_string()).collect();
    assert_eq!(pages.first().map(String::as_str), Some("Operators"), "the full layout's first page: {pages:?}");

    let mut colors: Vec<(i32, i32)> = vec![];
    for (n, shot) in [(1usize, "fm-layout-fantom-op1"), (3, "fm-layout-fantom-op3")] {
        if n != 1 {
            let top = &panels(&s.ui)[0];
            let chip = top.boxes.iter().filter(|b| b.edge == -1 && b.text == n.to_string()).last().expect("the operator's chip");
            let (x, y) = (chip.x + chip.w / 2., chip.y + chip.h / 2.);
            assert!(p.view_down(0, x, y));
            p.view_up(0, x, y);
            s.frame();
            p.shown();
            s.frame();
        }
        let all = panels(&s.ui);
        // The combined graph is the one graph: handles on the overview only.
        assert!(all[0].points.row_count() > 0, "the combined graph has the chosen operator's handles");
        assert!(all.iter().skip(1).all(|q| q.points.row_count() == 0), "no second graph");
        // The table: a row for each of the eight operators.
        let chips = all[0].boxes.iter().filter(|b| b.fill >= 16 && b.edge == -1 && b.text.parse::<usize>().is_ok()).count();
        assert_eq!(chips, 8, "eight rows in the table");
        // The chosen operator's color on the handles, the stage rows and the controls (0 for operator 1).
        let own = n as i32 - 1;
        assert_eq!(all[0].node, 16 + own, "the handles' color");
        let tl = tiles(&s);
        let compact: Vec<&crate::GridTile> = tl.iter().filter(|t| t.compact).collect();
        assert!(!compact.is_empty() && compact.iter().all(|t| t.op == own), "the rows' and controls' color: {:?}", compact.iter().map(|t| t.op).collect::<Vec<_>>());
        colors.push((all[0].node, own));
        // The stage rows (Time, Level) are one continuous row each; the controls under them end at the right edge.
        let mut ys: Vec<f32> = compact.iter().map(|t| t.y).collect();
        ys.sort_by(|a, b| a.total_cmp(b));
        ys.dedup();
        assert!(ys.len() >= 3, "a Time row, a Level row and the controls: {ys:?}");
        let row = |y: f32| -> Vec<(f32, f32)> {
            let mut r: Vec<(f32, f32)> = compact.iter().filter(|t| t.y == y).map(|t| (t.x, t.x + t.w)).collect();
            r.sort_by(|a, b| a.0.total_cmp(&b.0));
            r
        };
        let right = compact.iter().map(|t| t.x + t.w).fold(0., f32::max);
        for &y in &ys {
            let r = row(y);
            assert!(r.windows(2).all(|w| (w[1].0 - w[0].1).abs() < 6.), "no empty column in the row at {y}: {r:?}");
            assert!((r.last().unwrap().1 - right).abs() < 1., "the row at {y} reaches the right edge ({right}): {r:?}");
        }
        png(&s, shot);
    }
    assert_eq!(colors, [(16, 0), (18, 2)]);
}
