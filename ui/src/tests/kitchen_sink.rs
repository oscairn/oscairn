// SPDX-License-Identifier: AGPL-3.0-or-later
//! Kitchen Sink visual documentation renderer & verification test (RFC 0051, #983).
//!
//! Run with `OSCAIRN_UPDATE_KITCHEN_SINK=1 cargo test --manifest-path ui/Cargo.toml --features widgets --lib kitchen_sink`
//! to render crisp PNGs into `docs/images/kitchen-sink/`. Normal test runs render every scene headlessly
//! to verify zero errors & non-empty pixels, and assert that every documented PNG exists and is non-empty.
#![cfg(feature = "widgets")]

use super::*;
use crate::params::Request;
use crate::widgets;
use slint::platform::software_renderer::RepaintBufferType;
use std::path::{Path, PathBuf};

fn docs_images_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/images/kitchen-sink")
}

fn force_full_render(s: &mut Screen) {
    let (window, pixels, w) = (&s.window, &mut s.pixels, s.w);
    window.request_redraw();
    window.draw_if_needed(|r| {
        r.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
        r.render(pixels, w);
        r.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
    });
}

fn maybe_save(s: &mut Screen, name: &str) {
    force_full_render(s);
    assert!(s.pixels.iter().any(|p| p.r > 120 || p.g > 120 || p.b > 120), "{name}: rendered image must not be blank");
    if std::env::var_os("OSCAIRN_UPDATE_KITCHEN_SINK").is_some() {
        let dir = docs_images_dir();
        std::fs::create_dir_all(&dir).unwrap();
        png_of(dir.to_str().unwrap(), &s.pixels, s.w, s.h, name);
    }
}

fn render_layout_scene(w: usize, h: usize, ps: serde_json::Value, vals: serde_json::Value, texts: &[((u32, u64), &str)], layout_json: String, name: &str) {
    let mut s = Screen::sized(w, h);
    s.set_scale(1.0);
    s.ui.set_screen(7);
    app_theme(&s);
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(1, "Kitchen Sink");
    p.set_layouts(vec![layout_json]);
    p.shown();
    p.reply(Request::List, Ok(ps));
    p.reply(Request::Values, Ok(vals));
    for &((id, v), t) in texts {
        p.reply(Request::Text(id, (v as f64).to_bits()), Ok(json!({"text": t})));
    }
    p.settle();
    s.ui.global::<crate::GridState>().set_cursor_visible(false);
    s.frame();
    p.shown();
    s.frame();
    maybe_save(&mut s, name);
}

fn render_widget_scene(w: usize, h: usize, slint_src: &str, component: &str, name: &str) {
    let dir = std::env::temp_dir().join(format!("oscairn-ks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();
    let file_name = format!("{name}.slint");
    std::fs::write(dir.join("widgets").join(&file_name), slint_src).unwrap();

    widgets::reset();
    widgets::FRAME_CAP.with(|c| c.set(std::time::Duration::from_secs(5)));
    widgets::compile_widget(&dir.join("widgets"), &file_name, component)
        .unwrap_or_else(|e| panic!("{name}: widget compile/audit failed: {e}"));

    let mut s = Screen::sized(w, h);
    s.set_scale(1.0);
    s.ui.set_screen(7);
    app_theme(&s);
    let layout_json = json!({
        "format": "oscairn.layout", "version": 2,
        "screen": {"mode": "full", "min": {"width": 300, "height": 150}, "grid": {"columns": 12, "rows": 3}},
        "pages": [{"id": "ks", "title": name, "elements": [{
            "element": "widget",
            "source": format!("widgets/{file_name}"),
            "component": component,
            "api": 1,
            "parameters": [{"id": 1}],
            "fallback": {"element": "knob", "parameter": {"id": 1}},
            "place": {"x": 0, "y": 0, "w": 12, "h": 3}
        }]}]
    })
    .to_string();
    let ps = json!({"parameters": [
        {"id": 1, "name": "Demo", "module": "M", "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.5, "stepped": false, "flags": 0}
    ]});
    let mut p = crate::params::Screen::new(&s.ui);
    p.open(1, "Kitchen Sink");
    p.set_plugin("org.oscairn.kitchen-sink", "1.0", Some(dir.clone()));
    p.set_layouts(vec![layout_json]);
    p.shown();
    p.reply(Request::List, Ok(ps));
    p.reply(Request::Values, Ok(json!({"values": [{"node": 1, "param": 1, "value": 0.5}]})));
    s.ui.global::<crate::GridState>().set_cursor_visible(false);
    s.frame();
    p.shown();
    s.frame();
    while widgets::idle() {}
    p.widget_input();
    p.settle();
    s.frame();
    s.frame();
    assert!(p.widget_instance(0).is_some(), "{name}: widget failed to compile/mount (fell back to fallback)");
    maybe_save(&mut s, name);
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kitchen_sink_renders_and_verifies_docs_images() {
    // 1. buttons-and-switches.png: all 6 switch styles in ON & OFF states + list (box vs segmented)
    {
        let sw = |id: u32, name: &str| {
            json!({"id": id, "name": name, "module": "SW", "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.0, "stepped": true, "flags": 0})
        };
        let ls = |id: u32, name: &str| {
            json!({"id": id, "name": name, "module": "L", "minimum": 0.0, "maximum": 2.0, "defaultValue": 1.0, "stepped": true, "flags": 0})
        };
        let ps = json!({"parameters": [
            sw(1, "box (ON)"), sw(2, "pill (ON)"), sw(3, "led (ON)"), sw(4, "rocker (ON)"), sw(5, "flat (ON)"), sw(6, "stop-tab (ON)"),
            sw(7, "box (OFF)"), sw(8, "pill (OFF)"), sw(9, "led (OFF)"), sw(10, "rocker (OFF)"), sw(11, "flat (OFF)"), sw(12, "stop-tab (OFF)"),
            ls(13, "list: box"), ls(14, "list: segmented"),
        ]});
        let vals = json!({"values": [
            {"node": 1, "param": 1, "value": 1.0}, {"node": 1, "param": 2, "value": 1.0},
            {"node": 1, "param": 3, "value": 1.0}, {"node": 1, "param": 4, "value": 1.0},
            {"node": 1, "param": 5, "value": 1.0}, {"node": 1, "param": 6, "value": 1.0},
            {"node": 1, "param": 7, "value": 0.0}, {"node": 1, "param": 8, "value": 0.0},
            {"node": 1, "param": 9, "value": 0.0}, {"node": 1, "param": 10, "value": 0.0},
            {"node": 1, "param": 11, "value": 0.0}, {"node": 1, "param": 12, "value": 0.0},
            {"node": 1, "param": 13, "value": 1.0}, {"node": 1, "param": 14, "value": 1.0},
        ]});
        let layout_json = json!({
            "format": "oscairn.layout", "version": 2,
            "screen": {"mode": "full", "min": {"width": 300, "height": 150}, "grid": {"columns": 12, "rows": 4}},
            "pages": [{"id": "sw", "title": "Buttons & Switches", "elements": [
                {"element": "label", "text": "Switch Styles — ON (top) vs OFF (bottom)", "place": {"x": 0, "y": 0, "w": 12, "h": 1}},
                {"element": "switch", "parameter": {"id": 1}, "style": "box", "place": {"x": 0, "y": 1, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 2}, "style": "pill", "place": {"x": 2, "y": 1, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 3}, "style": "led", "place": {"x": 4, "y": 1, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 4}, "style": "rocker", "place": {"x": 6, "y": 1, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 5}, "style": "flat", "place": {"x": 8, "y": 1, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 6}, "style": "stop-tab", "place": {"x": 10, "y": 1, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 7}, "style": "box", "place": {"x": 0, "y": 2, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 8}, "style": "pill", "place": {"x": 2, "y": 2, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 9}, "style": "led", "place": {"x": 4, "y": 2, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 10}, "style": "rocker", "place": {"x": 6, "y": 2, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 11}, "style": "flat", "place": {"x": 8, "y": 2, "w": 2, "h": 1}},
                {"element": "switch", "parameter": {"id": 12}, "style": "stop-tab", "place": {"x": 10, "y": 2, "w": 2, "h": 1}},
                {"element": "list", "parameter": {"id": 13}, "style": "box", "place": {"x": 0, "y": 3, "w": 5, "h": 1}},
                {"element": "list", "parameter": {"id": 14}, "style": "segmented", "place": {"x": 5, "y": 3, "w": 7, "h": 1}},
            ]}]
        })
        .to_string();
        render_layout_scene(
            1200,
            520,
            ps,
            vals,
            &[((13, 0), "LP12"), ((13, 1), "LP24"), ((13, 2), "HP12"), ((14, 0), "LP12"), ((14, 1), "LP24"), ((14, 2), "HP12")],
            layout_json,
            "buttons-and-switches",
        );
    }

    // 2. sliders-and-bars.png: all 4 slider styles (bar, compact, bipolar, vertical)
    {
        let sl = |id: u32, name: &str| {
            json!({"id": id, "name": name, "module": "SL", "minimum": 0.0, "maximum": 1.0, "defaultValue": 0.5, "stepped": false, "flags": 0})
        };
        let ps = json!({"parameters": [
            sl(1, "slider: bar (default)"), sl(2, "slider: compact"), sl(3, "slider: bipolar (-24%)"),
            sl(4, "slider: bipolar (+50%)"), sl(5, "Vert 1"), sl(6, "Vert 2"), sl(7, "Vert 3"),
        ]});
        let vals = json!({"values": [
            {"node": 1, "param": 1, "value": 0.68}, {"node": 1, "param": 2, "value": 0.74},
            {"node": 1, "param": 3, "value": 0.26}, {"node": 1, "param": 4, "value": 0.75},
            {"node": 1, "param": 5, "value": 0.85}, {"node": 1, "param": 6, "value": 0.55},
            {"node": 1, "param": 7, "value": 0.30},
        ]});
        let layout_json = json!({
            "format": "oscairn.layout", "version": 2,
            "screen": {"mode": "full", "min": {"width": 300, "height": 150}, "grid": {"columns": 12, "rows": 4}},
            "pages": [{"id": "sl", "title": "Sliders & Bars", "elements": [
                {"element": "slider", "parameter": {"id": 1}, "style": "bar", "place": {"x": 0, "y": 0, "w": 6, "h": 1}},
                {"element": "slider", "parameter": {"id": 2}, "style": "compact", "place": {"x": 0, "y": 1, "w": 6, "h": 1}},
                {"element": "slider", "parameter": {"id": 3}, "style": "bipolar", "place": {"x": 0, "y": 2, "w": 6, "h": 1}},
                {"element": "slider", "parameter": {"id": 4}, "style": "bipolar", "place": {"x": 0, "y": 3, "w": 6, "h": 1}},
                {"element": "slider", "parameter": {"id": 5}, "style": "vertical", "place": {"x": 6, "y": 0, "w": 2, "h": 4}},
                {"element": "slider", "parameter": {"id": 6}, "style": "vertical", "place": {"x": 8, "y": 0, "w": 2, "h": 4}},
                {"element": "slider", "parameter": {"id": 7}, "style": "vertical", "place": {"x": 10, "y": 0, "w": 2, "h": 4}},
            ]}]
        })
        .to_string();
        render_layout_scene(1100, 480, ps, vals, &[], layout_json, "sliders-and-bars");
    }

    // 3. graphs-and-plots.png: CurvePlot (ADSR, FM Multi-Stage, Filter/EQ) + ZoneMap
    {
        let src = r#"import { OscairnWidget, Theme } from "@oscairn/widget-1.slint";
import { CurvePlot, ZoneMap } from "@oscairn/controls-1.slint";

export component GraphsShowcase inherits OscairnWidget {
    Rectangle { background: Theme.background; }
    VerticalLayout {
        padding: 12px;
        spacing: 12px;
        HorizontalLayout {
            vertical-stretch: 1;
            spacing: 12px;
            CurvePlot {
                horizontal-stretch: 1;
                title: "ADSR ENVELOPE";
                readout: "A 18ms  D 140ms  S 62%  R 310ms";
                points: [{ x: 0.0, y: 0.0 }, { x: 0.16, y: 1.0 }, { x: 0.42, y: 0.62 }, { x: 0.72, y: 0.62 }, { x: 0.96, y: 0.0 }];
                handles: [
                    { x: 0.16, y: 1.0, label: "A", active: true, focused: true },
                    { x: 0.42, y: 0.62, label: "D", active: true, focused: false },
                    { x: 0.72, y: 0.62, label: "S", active: true, focused: false },
                    { x: 0.96, y: 0.0, label: "R", active: true, focused: false },
                ];
            }
            CurvePlot {
                horizontal-stretch: 1;
                title: "MULTI-STAGE FM ENVELOPE";
                readout: "L1 95  L2 58  L3 74  L4 0";
                curve-color: Theme.positive;
                points: [
                    { x: 0.0, y: 0.0 }, { x: 0.10, y: 0.95 }, { x: 0.28, y: 0.58 },
                    { x: 0.46, y: 0.74 }, { x: 0.68, y: 0.45 }, { x: 0.85, y: 0.22 }, { x: 1.0, y: 0.0 },
                ];
                handles: [
                    { x: 0.10, y: 0.95, label: "1", active: true, focused: false },
                    { x: 0.28, y: 0.58, label: "2", active: true, focused: true },
                    { x: 0.46, y: 0.74, label: "3", active: true, focused: false },
                    { x: 0.68, y: 0.45, label: "4", active: true, focused: false },
                    { x: 0.85, y: 0.22, label: "5", active: true, focused: false },
                ];
            }
        }
        HorizontalLayout {
            vertical-stretch: 1;
            spacing: 12px;
            CurvePlot {
                horizontal-stretch: 1;
                title: "FILTER / EQ RESPONSE";
                readout: "Bell +5.2 dB @ 1.8 kHz  Q 1.4";
                fill-baseline: 0.5;
                points: [
                    { x: 0.0, y: 0.35 }, { x: 0.10, y: 0.46 }, { x: 0.20, y: 0.50 }, { x: 0.32, y: 0.50 },
                    { x: 0.44, y: 0.54 }, { x: 0.54, y: 0.72 }, { x: 0.62, y: 0.84 }, { x: 0.70, y: 0.70 },
                    { x: 0.80, y: 0.52 }, { x: 0.90, y: 0.44 }, { x: 1.0, y: 0.30 },
                ];
                handles: [
                    { x: 0.10, y: 0.46, label: "HP", active: true, focused: false },
                    { x: 0.62, y: 0.84, label: "Mid", active: true, focused: true },
                    { x: 0.90, y: 0.44, label: "HS", active: true, focused: false },
                ];
            }
            ZoneMap {
                horizontal-stretch: 1;
                min-key: 12;
                max-key: 108;
                zones: [
                    { low-key: 24, high-key: 47, low-vel: 0, high-vel: 127, label: "Sub Bass", selected: false, color-index: 1 },
                    { low-key: 48, high-key: 84, low-vel: 0, high-vel: 74, label: "Piano mp", selected: false, color-index: 2 },
                    { low-key: 48, high-key: 84, low-vel: 75, high-vel: 127, label: "Piano ff", selected: true, color-index: 0 },
                    { low-key: 85, high-key: 103, low-vel: 0, high-vel: 127, label: "Bells", selected: false, color-index: 3 },
                ];
            }
        }
    }
}
"#;
        render_widget_scene(1200, 620, src, "GraphsShowcase", "graphs-and-plots");
    }

    // 4. stage-cards-and-controls.png: StageCard, ToggleSwitch, LedButton, PillToggle, HBar, BiBar, VBar
    {
        let src = r#"import { OscairnWidget, Theme } from "@oscairn/widget-1.slint";
import { StageCard, ToggleSwitch, LedButton, PillToggle, HBar, BiBar, VBar } from "@oscairn/controls-1.slint";

export component StageShowcase inherits OscairnWidget {
    Rectangle { background: Theme.background; }
    HorizontalLayout {
        padding: 12px;
        spacing: 12px;
        StageCard {
            horizontal-stretch: 1;
            title: "OSCILLATOR A";
            active: true;
            selected: true;
            VerticalLayout {
                padding: 10px;
                spacing: 8px;
                HBar { value: 0.72; label: "Level"; value-text: "-3.2 dB"; }
                BiBar { value: 0.64; label: "Detune"; value-text: "+14 ct"; }
                BiBar { value: 0.35; label: "Pan"; value-text: "L30"; }
                HorizontalLayout {
                    spacing: 8px;
                    ToggleSwitch { horizontal-stretch: 1; checked: true; label: "Sync"; }
                    ToggleSwitch { horizontal-stretch: 1; checked: false; label: "Ring"; }
                }
            }
        }
        StageCard {
            horizontal-stretch: 1;
            title: "FILTER & DRIVE";
            active: true;
            VerticalLayout {
                padding: 10px;
                spacing: 8px;
                HBar { value: 0.58; label: "Cutoff"; value-text: "2.4 kHz"; focused: true; }
                HBar { value: 0.38; label: "Resonance"; value-text: "38%"; }
                HorizontalLayout {
                    spacing: 8px;
                    LedButton { horizontal-stretch: 1; on: true; label: "Drive"; }
                    LedButton { horizontal-stretch: 1; on: false; label: "KeyTrk"; }
                }
                HorizontalLayout {
                    spacing: 6px;
                    PillToggle { horizontal-stretch: 1; active: true; label: "LP24"; }
                    PillToggle { horizontal-stretch: 1; active: false; label: "BP12"; }
                    PillToggle { horizontal-stretch: 1; active: false; label: "HP12"; }
                }
            }
        }
        StageCard {
            width: 220px;
            title: "MIXER SENDS";
            active: false;
            HorizontalLayout {
                padding: 10px;
                spacing: 8px;
                VBar { horizontal-stretch: 1; height: 150px; value: 0.82; label: "Dry"; value-text: "82%"; }
                VBar { horizontal-stretch: 1; height: 150px; value: 0.45; label: "Dly"; value-text: "45%"; }
                VBar { horizontal-stretch: 1; height: 150px; value: 0.62; label: "Rev"; value-text: "62%"; fill-color: Theme.positive; }
            }
        }
    }
}
"#;
        render_widget_scene(1100, 340, src, "StageShowcase", "stage-cards-and-controls");
    }

    // 5. instrument-primitives.png: XYPad, StepBar, LevelMeter, GrMeter, WaveView, StepDial, ModSlot, KeyStrip
    {
        let src = r#"import { OscairnWidget, Theme } from "@oscairn/widget-1.slint";
import { XYPad, StepBar, LevelMeter, GrMeter, WaveView, StepDial, ModSlot, KeyStrip } from "@oscairn/controls-1.slint";

export component InstrumentShowcase inherits OscairnWidget {
    Rectangle { background: Theme.background; }
    VerticalLayout {
        padding: 12px;
        spacing: 12px;
        HorizontalLayout {
            vertical-stretch: 1;
            spacing: 12px;
            XYPad {
                width: 220px;
                x-value: 0.64;
                y-value: 0.72;
                x-label: "MORPH X";
                y-label: "TIMBRE Y";
                readout: "64% / 72%";
            }
            StepBar {
                horizontal-stretch: 1;
                active-step: 4;
                values: [0.85, 0.45, 0.70, 0.30, 0.92, 0.60, 0.50, 0.78, 0.40, 0.65, 0.88, 0.35, 0.55, 0.72, 0.48, 0.80];
            }
            HorizontalLayout {
                width: 96px;
                spacing: 6px;
                LevelMeter { horizontal-stretch: 1; height: 100%; peak: 0.82; rms: 0.62; label: "L"; }
                LevelMeter { horizontal-stretch: 1; height: 100%; peak: 0.76; rms: 0.58; label: "R"; }
                GrMeter { horizontal-stretch: 1; height: 100%; reduction: 0.36; label: "GR"; }
            }
        }
        HorizontalLayout {
            height: 120px;
            spacing: 12px;
            WaveView {
                horizontal-stretch: 1;
                title: "SAMPLE WAVEFORM (START / LOOP / END)";
                start: 0.08;
                end: 0.92;
                loop-start: 0.28;
                loop-end: 0.74;
                peaks: [0.15, 0.42, 0.88, 0.95, 0.78, 0.65, 0.72, 0.84, 0.62, 0.55, 0.68, 0.74, 0.60, 0.52, 0.64, 0.70, 0.58, 0.48, 0.56, 0.62, 0.50, 0.44, 0.38, 0.30, 0.22, 0.16, 0.10, 0.06];
            }
            HorizontalLayout {
                width: 170px;
                spacing: 8px;
                StepDial { horizontal-stretch: 1; height: 100%; title: "FOOTAGE"; labels: ["16'", "8'", "4'", "2'"]; value: 1; focused: true; }
                StepDial { horizontal-stretch: 1; height: 100%; title: "SLOPE"; labels: ["12dB", "18dB", "24dB"]; value: 2; }
            }
        }
        HorizontalLayout {
            height: 82px;
            spacing: 12px;
            VerticalLayout {
                horizontal-stretch: 1;
                spacing: 6px;
                ModSlot { source: "LFO 1"; target: "Cutoff"; depth: 0.78; depth-text: "+56%"; active: true; }
                ModSlot { source: "Env 2"; target: "Pitch"; depth: 0.32; depth-text: "-36%"; active: true; }
            }
            KeyStrip {
                horizontal-stretch: 1;
                height: 100%;
                min-key: 36;
                max-key: 83;
                low-key: 48;
                high-key: 72;
                root-key: 60;
            }
        }
    }
}
"#;
        render_widget_scene(1200, 520, src, "InstrumentShowcase", "instrument-primitives");
    }

    // 6. visual-grid-picker.png: VisualGridPicker compact preview tile + expanded modal card grid
    {
        let src = r#"import { OscairnWidget, Theme } from "@oscairn/widget-1.slint";
import { VisualGridPicker } from "@oscairn/controls-1.slint";

export component PickerShowcase inherits OscairnWidget {
    Rectangle { background: Theme.background; }
    HorizontalLayout {
        padding: 12px;
        spacing: 14px;
        VerticalLayout {
            width: 240px;
            alignment: start;
            spacing: 10px;
            Text { text: "COMPACT PREVIEW (CLOSED)"; color: Theme.muted; font-size: Theme.small * 0.82; font-weight: 700; }
            VisualGridPicker {
                height: 120px;
                title: "FM ALGORITHM";
                selected: 2;
                open: false;
                focused: true;
                items: [
                    { index: 0, label: "Alg 1: 4→3→2→1", subtitle: "", glyph: "M 15 12 L 45 12 L 45 30 L 15 30 Z M 55 12 L 85 12 L 85 30 L 55 30 Z M 45 21 L 55 21 M 30 30 L 30 48 M 70 30 L 70 48 M 15 48 L 85 48" },
                    { index: 1, label: "Alg 2: Dual Stack", subtitle: "", glyph: "M 15 12 L 45 12 L 45 28 L 15 28 Z M 55 12 L 85 12 L 85 28 L 55 28 Z M 30 28 L 30 48 M 70 28 L 70 48" },
                    { index: 2, label: "Alg 3: Y-Branch", subtitle: "", glyph: "M 10 10 L 36 10 L 36 26 L 10 26 Z M 64 10 L 90 10 L 90 26 L 64 26 Z M 23 26 L 50 38 L 77 26 M 36 38 L 64 38 L 64 54 L 36 54 Z" },
                ];
            }
            VisualGridPicker {
                height: 120px;
                title: "LA STRUCTURE";
                selected: 0;
                open: false;
                items: [
                    { index: 0, label: "S1: Synth + Synth", subtitle: "", glyph: "M 10 15 L 40 15 L 40 45 L 10 45 Z M 60 15 L 90 15 L 90 45 L 60 45 Z M 40 30 L 60 30" },
                ];
            }
        }
        VisualGridPicker {
            horizontal-stretch: 1;
            title: "FM ALGORITHMS — EXPANDED GRID";
            columns: 4;
            page-size: 8;
            selected: 2;
            open: true;
            items: [
                { index: 0, label: "Alg 1: Serial", subtitle: "", glyph: "M 15 10 L 42 10 L 42 24 L 15 24 Z M 58 10 L 85 10 L 85 24 L 58 24 Z M 42 17 L 58 17 M 71 24 L 71 48 M 20 48 L 80 48" },
                { index: 1, label: "Alg 2: Dual", subtitle: "", glyph: "M 15 10 L 42 10 L 42 24 L 15 24 Z M 58 10 L 85 10 L 85 24 L 58 24 Z M 28 24 L 28 48 M 71 24 L 71 48" },
                { index: 2, label: "Alg 3: Y-Branch", subtitle: "", glyph: "M 10 10 L 36 10 L 36 24 L 10 24 Z M 64 10 L 90 10 L 90 24 L 64 24 Z M 23 24 L 50 36 L 77 24 M 36 36 L 64 36 L 64 52 L 36 52 Z" },
                { index: 3, label: "Alg 4: Shared Mod", subtitle: "", glyph: "M 36 8 L 64 8 L 64 22 L 36 22 Z M 50 22 L 24 36 M 50 22 L 76 36 M 10 36 L 38 36 L 38 52 L 10 52 Z M 62 36 L 90 36 L 90 52 L 62 52 Z" },
                { index: 4, label: "Alg 5: Organ", subtitle: "", glyph: "M 8 20 L 26 20 L 26 42 L 8 42 Z M 31 20 L 49 20 L 49 42 L 31 42 Z M 54 20 L 72 20 L 72 42 L 54 42 Z M 77 20 L 95 20 L 95 42 L 77 42 Z" },
                { index: 5, label: "Alg 6: Saw Wave", subtitle: "", glyph: "M 10 46 L 45 14 L 45 46 L 80 14 L 80 46" },
                { index: 6, label: "Alg 7: Square", subtitle: "", glyph: "M 10 46 L 10 14 L 38 14 L 38 46 L 66 46 L 66 14 L 90 14" },
                { index: 7, label: "Alg 8: Triangle", subtitle: "", glyph: "M 10 30 L 30 12 L 50 48 L 70 12 L 90 30" },
                { index: 8, label: "Alg 9: Feedback", subtitle: "", glyph: "M 30 14 L 70 14 L 70 46 L 30 46 Z" },
            ];
        }
    }
}
"#;
        render_widget_scene(1100, 440, src, "PickerShowcase", "visual-grid-picker");
    }

    // Verify every documented Kitchen Sink PNG exists and is non-empty.
    let dir = docs_images_dir();
    for name in [
        "buttons-and-switches.png",
        "sliders-and-bars.png",
        "graphs-and-plots.png",
        "stage-cards-and-controls.png",
        "instrument-primitives.png",
        "visual-grid-picker.png",
    ] {
        let p = dir.join(name);
        let meta = std::fs::metadata(&p).unwrap_or_else(|e| panic!("missing Kitchen Sink PNG {}: {e} (run with OSCAIRN_UPDATE_KITCHEN_SINK=1)", p.display()));
        assert!(meta.len() > 1000, "Kitchen Sink PNG {} is unexpectedly small ({} bytes)", p.display(), meta.len());
    }
}
