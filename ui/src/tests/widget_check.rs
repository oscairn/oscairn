// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0051 step 5 (#625): the widget check `oscairn-plugin-check` runs (`oscairn-ui --check-widgets`, src/widgets.rs
//! `check_layout`) refuses what the runtime refuses, one fixture per denied item and per limit, naming the layout file,
//! the element's JSON path, the widget file and the problem; the example widget the guide shows passes.
#![cfg(feature = "widgets")]

use crate::widgets;
use serde_json::json;
use std::path::{Path, PathBuf};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oscairn-widget-check-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("widgets")).unwrap();
    dir
}

/// A layout of one widget element per `(file, component)`, each bound to four parameters.
fn layout(dir: &Path, widgets: &[(&str, &str)]) -> PathBuf {
    let elements: Vec<_> = widgets
        .iter()
        .map(|(file, component)| {
            json!({"element": "widget", "source": format!("widgets/{file}"), "component": component, "api": 1,
                "parameters": [{"id": 1}, {"id": 2}, {"id": 3}, {"id": 4}],
                "fallback": {"element": "knob", "parameter": {"id": 1}}, "place": {"x": 0, "y": 0, "w": 12, "h": 4}})
        })
        .collect();
    let text = json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "p", "elements": elements}]});
    let file = dir.join("check.json");
    std::fs::write(&file, text.to_string()).unwrap();
    file
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/widgets").join(name)).unwrap()
}

const HEAD: &str = "import { OscairnWidget, Theme } from \"@oscairn/widget-1.slint\";\n";

#[test]
fn the_check_refuses_each_denied_item_and_limit() {
    let dir = scratch("denied");
    let w = dir.join("widgets");
    // Each case: its file, its component, its text and the words of its refusal, with the file and line it names (a file that
    // cannot be read is named alone, by the import).
    let body = |inner: &str| format!("{HEAD}export component W inherits OscairnWidget {{ {inner} }}\n");
    let cases: Vec<(String, &str, String, &str)> = vec![
        ("timer.slint".into(), "Ticks", fixture("timer.slint"), "timer.slint:6: a widget may not run a timer"),
        ("many.slint".into(), "Many", fixture("many.slint"), "many.slint:5: it can make about 2001 elements, more than 1000"),
        ("nested.slint".into(), "Nested", fixture("nested.slint"), "nested.slint:6: it can make about 10101 elements, more than 1000"),
        ("broken.slint".into(), "Broken", fixture("broken.slint"), "broken.slint:4: Unknown type 'nothing'"),
        ("bounds.slint".into(), "Bounds", fixture("bounds.slint"), "bounds.slint:5: stop 0 is not inside the widget"),
        ("strays.slint".into(), "W", "import { OscairnWidget, Stop } from \"@oscairn/widget-1.slint\";\nexport component W inherits OscairnWidget { in property <int> focused: -1; out property <[Stop]> stops: [{ x: focused == 0 ? 2 : 0, y: 0, w: 1, h: 1, label: \"A\", kind: \"value\", index: 0 }]; }\n".into(), "strays.slint:2: stop 0 is not inside the widget"),
        ("popup.slint".into(), "W", body("p := PopupWindow { } TouchArea { clicked => { p.show(); } }"), "popup.slint:2: a widget may not open a popup"),
        ("input.slint".into(), "W", body("TextInput { }"), "input.slint:2: a widget may not have a TextInput"),
        ("inherits.slint".into(), "W", format!("{HEAD}component Box inherits FocusScope {{ }}\nexport component W inherits OscairnWidget {{ Box {{ }} }}\n"), "inherits.slint:3: a widget may not have a FocusScope"),
        ("focus.slint".into(), "W", body("FocusScope { key-pressed(e) => { accept } }"), "focus.slint:2: a widget may not have a FocusScope"),
        ("drag.slint".into(), "W", body("DragArea { }"), "drag.slint:2: a widget may not have a DragArea"),
        ("drop.slint".into(), "W", body("DropArea { }"), "drop.slint:2: a widget may not have a DropArea"),
        ("url.slint".into(), "W", body("Image { source: @image-url(\"https://example.org/x.png\"); }"), "url.slint:2: an image from a URL"),
        ("outside.slint".into(), "W", body("Image { source: @image-url(\"../x.png\"); }"), "outside.slint:2: an image that is not a file"),
        ("font.slint".into(), "W", format!("import \"face.ttf\";\n{}", body("")), "font.slint:1: a widget may not register a font"),
        ("unbounded.slint".into(), "W", format!("{HEAD}export component W inherits OscairnWidget {{ in property <int> n; for i in n: Rectangle {{ }} }}\n"), "unbounded.slint:2: it can make about inf elements, more than 1000"),
        ("feed.slint".into(), "W", body("in property <[[float]]> data; for v in root.data[0]: Rectangle { width: v * 1px; }"), "feed.slint:2: it can make about 4097 elements, more than 1000"),
        ("grow.slint".into(), "W", body("property <[int]> a; TouchArea { clicked => { a.push(1); } }"), "grow.slint:2: a widget may not call ArrayPush"),
        ("large.slint".into(), "W", body(&format!("/* {} */", "x".repeat(17 * 1024))), "larger than 16384"),
        ("absent.slint".into(), "W", String::new(), "Cannot find requested import"),
        // The allow list (#722): Slint's std-widgets, which carry text input, focus and popups inside; input beyond a touch;
        // a second window; animations that never end; the clock and the log.
        ("lineedit.slint".into(), "W", format!("import {{ LineEdit }} from \"std-widgets.slint\";\n{}", body("LineEdit { }")), "lineedit.slint:3: a widget may not have a "),
        ("combobox.slint".into(), "W", format!("import {{ ComboBox }} from \"std-widgets.slint\";\n{}", body("ComboBox { model: [\"a\"]; }")), "combobox.slint:3: a widget may not "),
        ("button.slint".into(), "W", format!("import {{ Button }} from \"std-widgets.slint\";\n{}", body("b := Button { clicked => { b.focus(); } }")), "button.slint:3: a widget may not "),
        ("slider.slint".into(), "W", format!("import {{ Slider }} from \"std-widgets.slint\";\n{}", body("Slider { }")), "slider.slint:3: a widget may not have a "),
        ("move.slint".into(), "W", body("WindowMoveArea { }"), "move.slint:2: a widget may not have a WindowMoveArea"),
        ("window.slint".into(), "W", body("Window { }"), "window.slint:2: a widget may not have a WindowItem"),
        ("flick.slint".into(), "W", body("Flickable { }"), "flick.slint:2: a widget may not have a Flickable"),
        ("swipe.slint".into(), "W", body("SwipeGestureHandler { }"), "swipe.slint:2: a widget may not have a SwipeGestureHandler"),
        ("forever.slint".into(), "W", body("r := Rectangle { x: 10px; animate x { duration: 1s; iteration-count: -1; } }"), "forever.slint:2: a widget may not run an animation that never ends"),
        ("tick.slint".into(), "W", body("Rectangle { x: mod(animation-tick() / 1ms, 100) * 1px; }"), "tick.slint:2: a widget may not call AnimationTick"),
        ("debug.slint".into(), "W", body("TouchArea { clicked => { debug(\"x\"); } }"), "debug.slint:2: a widget may not call Debug"),
        ("named.slint".into(), "Other", body(""), "No exported type called 'Other'"),
        // What a global of the widget's does is the widget's (its own file's too).
        ("global.slint".into(), "W", format!("{HEAD}global G {{\n    public function log() {{\n        debug(\"x\");\n    }}\n}}\n{}", body("TouchArea { clicked => { G.log(); } }").replace(HEAD, "")), "global.slint:4: a widget may not call Debug"),
        ("clock.slint".into(), "W", format!("import {{ Clock }} from \"clock-of.slint\";\n{}", body("Rectangle { x: Clock.now; }")), "clock-of.slint:2: a widget may not call AnimationTick"),
    ];
    std::fs::write(w.join("face.ttf"), b"not really a font").unwrap();
    std::fs::write(w.join("clock-of.slint"), "export global Clock {\n    out property <length> now: mod(animation-tick() / 1ms, 100) * 1px;\n}\n").unwrap();
    for (file, _, text, _) in &cases {
        if !text.is_empty() {
            std::fs::write(w.join(file), text).unwrap();
        }
    }
    let file = layout(&dir, &cases.iter().map(|(f, c, _, _)| (f.as_str(), *c)).collect::<Vec<_>>());
    let (passed, lines) = widgets::check_layout(&file);
    assert!(!passed, "{lines:#?}");
    for (k, (f, c, _, why)) in cases.iter().enumerate() {
        let at = format!("FAIL: widget check.json/pages/0/elements/{k} widgets/{f} ({c}): ");
        assert!(lines.iter().any(|l| l.starts_with(&at) && l.contains(why)), "{f}: no \"{at}...{why}\" in {lines:#?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_check_holds_a_folder_to_its_limits() {
    let dir = scratch("limits");
    let w = dir.join("widgets");
    let one = format!("{HEAD}export component W inherits OscairnWidget {{ }}\n");
    for k in 0..33 {
        std::fs::write(w.join(format!("w{k}.slint")), &one).unwrap();
    }
    std::fs::create_dir_all(w.join("images")).unwrap();
    std::fs::write(w.join("images/a.png"), vec![0u8; 1024 * 1024 + 1]).unwrap();
    std::fs::write(w.join("images/b.png"), vec![0u8; 1024 * 1024]).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("check.json"), w.join("link.slint")).unwrap();
    let (passed, lines) = widgets::check_layout(&layout(&dir, &[("w0.slint", "W")]));
    assert!(!passed);
    assert!(lines.iter().any(|l| l == "FAIL: widgets folder: 33 widget files, more than 32"), "{lines:#?}");
    assert!(lines.iter().any(|l| l == "FAIL: widgets folder: 2097153 bytes of images, more than 2097152"), "{lines:#?}");
    #[cfg(unix)]
    assert!(lines.iter().any(|l| l.starts_with("FAIL: widgets folder: widgets/link.slint is a link")), "{lines:#?}");
    // The widget itself passes, with a warning: four parameters, one stop (its whole rectangle).
    assert!(lines.iter().any(|l| l.starts_with("ok: widget check.json/pages/0/elements/0 widgets/w0.slint (W) compiles")), "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("warning: widget check.json/pages/0/elements/0 widgets/w0.slint (W) binds 4 parameters and has 1 focus stops")), "{lines:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The check warns of each color a widget's files write (RFC 0051, Theming), where it is written, and of a change that
/// repaints the whole widget (the owner, 2026-12-15); neither refuses it.
#[test]
fn the_check_warns_of_fixed_colors_and_whole_repaints() {
    let dir = scratch("warnings");
    let w = dir.join("widgets");
    let stops = "in property <[float]> values; out property <[Stop]> stops: [{ x: 0, y: 0, w: 0.2, h: 1, label: \"A\", kind: \"value\", index: 0 }, \
        { x: 0.2, y: 0, w: 0.2, h: 1, label: \"B\", kind: \"value\", index: 1 }, { x: 0.4, y: 0, w: 0.2, h: 1, label: \"C\", kind: \"value\", index: 2 }, \
        { x: 0.6, y: 0, w: 0.2, h: 1, label: \"D\", kind: \"value\", index: 3 }];";
    let widget = |inner: &str| format!("import {{ OscairnWidget, Theme, Stop }} from \"@oscairn/widget-1.slint\";\nimport {{ Wood }} from \"wood.slint\";\nexport component W inherits OscairnWidget {{\n{stops}\n{inner}\n}}\n");
    std::fs::write(w.join("wood.slint"), "export global Wood {\n    out property <color> dark: #402010;\n}\n").unwrap();
    // Theme's colors, a transparent one and a name of the widget's own (`tan`) are none; a shape as wide as its value is not whole.
    std::fs::write(w.join("themed.slint"), widget("property <color> tan: Theme.ink;\nRectangle { x: 0; width: root.width * 0.3 * root.values[2]; background: tan; border-color: #0000; }\nTouchArea { }\nRectangle { background: transparent; }\nText { text: \"a color of the style's\"; }").replace("import { Wood } from \"wood.slint\";\n", "")).unwrap();
    std::fs::write(w.join("fixed.slint"), widget("Rectangle { background: Wood.dark; }\nRectangle { background: @linear-gradient(90deg, #ff0000, Colors.blue);\nborder-color: red; }\nRectangle { opacity: 0.5 + root.values[2] / 2; background: Theme.ink; }")).unwrap();
    let (passed, lines) = widgets::check_layout(&layout(&dir, &[("themed.slint", "W"), ("fixed.slint", "W")]));
    assert!(passed, "{lines:#?}");
    let at = "widget check.json/pages/0/elements/1 widgets/fixed.slint (W)";
    assert_eq!(lines.len(), 4, "{lines:#?}");
    assert!(lines[0].starts_with("ok: widget check.json/pages/0/elements/0 widgets/themed.slint (W) compiles"), "{lines:#?}");
    assert!(lines[1].starts_with(&format!("ok: {at} compiles")), "{lines:#?}");
    assert!(lines[2].starts_with(&format!("warning: {at}: a change of bound parameter 2 repaints the whole widget")), "{lines:#?}");
    // Each once, in any order of the files.
    let mut colors: Vec<&str> = lines[3].strip_prefix(&format!("warning: {at}: colors that follow no theme (Theme's do): ")).unwrap_or_else(|| panic!("{lines:#?}")).split(", ").collect();
    colors.sort();
    assert_eq!(colors, ["fixed.slint:6: #ff0000", "fixed.slint:6: Colors.blue", "fixed.slint:7: red", "wood.slint:2: #402010"], "{lines:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The guide's example widget (docs/layout-widgets.md), in the SDK's example instrument: the check passes it, and a
/// widget written for an API version this host lacks is a warning (its fallback is drawn), not a refusal.
#[test]
fn the_example_widget_passes() {
    let sine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sdk/rust/examples/sine/Layouts/sine.json");
    let (passed, lines) = widgets::check_layout(&sine);
    assert!(passed, "{lines:#?}");
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].starts_with("ok: widget sine.json/pages/0/elements/0 widgets/envelope.slint (Envelope) compiles and draws within the limits at 1280x480, 2 focus stops"), "{lines:#?}");
    let dir = scratch("api");
    std::fs::write(dir.join("v.json"), std::fs::read_to_string(&sine).unwrap().replace("\"api\": 1", "\"api\": 2")).unwrap();
    let (passed, lines) = widgets::check_layout(&dir.join("v.json"));
    assert!(passed && lines[0].starts_with("warning: widget v.json/pages/0/elements/0 widgets/envelope.slint (Envelope): widget API version 2 is not one this host draws"), "{lines:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A widget binds up to 128 parameters (#716): the check tries one at the edge, and refuses one past it by name. A widget
/// that is slow only while the selection it shares is on one entry is caught: the trial chooses each entry.
#[test]
fn the_check_takes_128_parameters_and_tries_each_entry_of_a_selection() {
    let dir = scratch("edge");
    std::fs::write(dir.join("widgets/ops.slint"), fixture("ops.slint")).unwrap();
    let bound = |n: usize, selection: Option<u64>| {
        let mut widget = json!({"element": "widget", "source": "widgets/ops.slint", "component": "Ops", "api": 1,
            "parameters": vec![json!({"id": 1}); n], "fallback": {"element": "knob", "parameter": {"id": 1}}, "place": {"x": 0, "y": 1, "w": 12, "h": 4}});
        let mut elements = vec![];
        if let Some(count) = selection {
            widget["selection"] = json!("op");
            elements.push(json!({"element": "selection", "id": "op", "count": count, "place": {"x": 0, "y": 0, "w": 12, "h": 1}}));
        }
        elements.push(widget);
        let text = json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 300, "height": 150}}, "pages": [{"id": "p", "elements": elements}]});
        std::fs::write(dir.join("edge.json"), text.to_string()).unwrap();
        widgets::check_layout(&dir.join("edge.json"))
    };
    let (passed, lines) = bound(128, Some(4));
    assert!(passed, "128 parameters pass: {lines:#?}");
    let (passed, lines) = bound(129, None);
    assert!(!passed && lines.iter().any(|l| l.contains("binds 129 parameters, more than 128")), "{lines:#?}");
    // 400 translucent layers (slowtrial.slint's) only while the third entry is chosen.
    let slow = format!(
        "{HEAD}export component Ops inherits OscairnWidget {{ in property <int> selected: -1; if root.selected == 2: Rectangle {{ for i in 400: Rectangle {{ opacity: 0.99; background: @linear-gradient(i * 1deg, Theme.accent, Theme.surface); }} }} }}\n"
    );
    std::fs::write(dir.join("widgets/ops.slint"), slow).unwrap();
    let (passed, lines) = bound(4, Some(4));
    assert!(!passed && lines.iter().any(|l| l.contains("a frame took")), "the third entry tried: {lines:#?}");
    let (passed, lines) = bound(4, Some(2));
    assert!(passed, "two entries never reach the third: {lines:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A widget that is slow only once its feeds hold numbers is caught (#626): the trial gives every feed the layout names,
/// each as long as one may be.
#[test]
fn the_check_tries_a_widget_with_its_feeds_full() {
    let dir = scratch("feeds");
    let slow = format!(
        "{HEAD}export component W inherits OscairnWidget {{ in property <[[float]]> data; if root.data[1][4095] != 0: Rectangle {{ for i in 400: Rectangle {{ opacity: 0.99; background: @linear-gradient(i * 1deg, Theme.accent, Theme.surface); }} }} }}\n"
    );
    std::fs::write(dir.join("widgets/w.slint"), slow).unwrap();
    let named = |feeds: &[&str]| {
        let file = layout(&dir, &[("w.slint", "W")]);
        let mut doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        doc["pages"][0]["elements"][0]["data"] = json!(feeds);
        std::fs::write(&file, doc.to_string()).unwrap();
        widgets::check_layout(&file)
    };
    let (passed, lines) = named(&["a", "b"]);
    assert!(!passed && lines.iter().any(|l| l.contains("a frame took")), "the second feed's last number tried: {lines:#?}");
    let (passed, lines) = named(&["a"]);
    assert!(passed, "one feed never reaches the second: {lines:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Step 3: an install's widgets are checked once, in a child process (here a stand-in for this program's widget check,
/// which the tests above cover): a refused widget is said, kept with its plugin version, file and the host's build, and
/// drawn as its fallback without being compiled; one that passed waits for the idle compile as before; a layout whose
/// widgets all have their verdict is not checked again, and a check that ends otherwise refuses what it did not answer.
#[test]
#[cfg(unix)]
fn an_installed_widget_is_checked_once_and_a_refused_one_is_its_fallback() {
    use std::os::unix::fs::PermissionsExt;
    let _s = crate::tests::Screen::new();
    let data = scratch("installed"); // a data folder of this test's own: the tests run at once
    let id = format!("org.example.check{}", std::process::id());
    let build = data.join("Plugins/clap").join(format!("{id}@1.2")).join("macos");
    std::fs::create_dir_all(build.join("Layouts/widgets")).unwrap();
    let one = format!("{HEAD}export component W inherits OscairnWidget {{ }}\n");
    std::fs::write(build.join("Layouts/widgets/good.slint"), &one).unwrap();
    std::fs::write(build.join("Layouts/widgets/bad.slint"), &one).unwrap();
    std::fs::write(build.join("x.clap"), b"").unwrap();
    layout(&build.join("Layouts"), &[("good.slint", "W"), ("bad.slint", "W")]);
    // The stand-in check: what the real one says of each, counting its runs.
    let runs = data.join(format!("runs-{id}"));
    let program = data.join(format!("check-{id}.sh"));
    std::fs::write(&program, format!(
        "#!/bin/sh\necho run >> '{}'\necho 'ok: widget check.json/pages/0/elements/0 widgets/good.slint (W) compiles and draws within the limits at 1x1, 1 focus stops'\necho 'FAIL: widget check.json/pages/0/elements/1 widgets/bad.slint (W): a widget may not run a timer'\nexit 1\n",
        runs.display()
    )).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    widgets::UNCHECKED_ALLOWED.with(|u| u.set(false));
    let (refused, passed) = widgets::check_installed(&data, &program);
    assert_eq!(refused, vec![format!("{id} 1.2: widgets/bad.slint: a widget may not run a timer")]);
    assert_eq!(passed.iter().map(|p| p.key.file.as_str()).collect::<Vec<_>>(), ["good.slint"], "what passed, to compile while idle");
    let (again, passed) = widgets::check_installed(&data, &program);
    assert!(again.is_empty() && passed.len() == 1, "checked once; what passed is still offered");
    assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);
    let kept: std::collections::HashMap<String, String> = serde_json::from_slice(&std::fs::read(data.join("widget-checks.json")).unwrap()).unwrap();
    let bad = kept.iter().find(|(k, _)| k.starts_with(&format!("{id}\t1.2\tbad.slint\tW\t"))).map(|(_, why)| why.as_str());
    assert_eq!(bad, Some("a widget may not run a timer"), "{kept:#?}");
    let widget = |file: &str| crate::plugin_layout::Widget {
        source: format!("widgets/{file}"),
        component: "W".into(),
        api: 1,
        params: vec![],
        knobs: vec![],
        selection: None,
        data: vec![],
        place: crate::plugin_layout::Place { x: 0, y: 0, w: 1, h: 1 },
        items: 0..0,
        labels: 0..0,
        tab: None,
    };
    let layouts = build.join("Layouts");
    match widgets::look(&id, "1.2", Some(&layouts), &widget("bad.slint")) {
        widgets::Look::Fallback(why) => assert_eq!(why, "refused when it was installed: a widget may not run a timer"),
        _ => panic!("a widget refused at install was not its fallback"),
    }
    assert!(matches!(widgets::look(&id, "1.2", Some(&layouts), &widget("good.slint")), widgets::Look::Waiting(..)), "a widget that passed is compiled when idle");
    // The file changed: checked again. A check that ends otherwise (a crash) refuses what it did not answer.
    std::fs::write(build.join("Layouts/widgets/good.slint"), format!("{one}// changed\n")).unwrap();
    std::fs::write(&program, "#!/bin/sh\necho 'something went wrong' >&2\nkill -SEGV $$\n").unwrap();
    let (refused, _) = widgets::check_installed(&data, &program);
    assert_eq!(refused.len(), 2, "{refused:#?}");
    assert!(refused.iter().all(|r| r.contains("the widget check ended abnormally") && r.contains("something went wrong")), "{refused:#?}");
    std::fs::remove_dir_all(data).unwrap();
}

/// The widgets guide (docs/layout-widgets.md) says what the code does: its In, Out and Called tables name the
/// contract's names, its Focus stops and Theme tables the library's fields (`@oscairn/widget-1.slint`), its limits are
/// the runtime's, and its example is the SDK's file the checks load. A name added or renamed on either side fails here.
#[test]
fn the_widgets_guide_matches_the_widget_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let guide = std::fs::read_to_string(root.join("docs/layout-widgets.md")).unwrap().replace("\r\n", "\n");
    let library = std::fs::read_to_string(root.join("ui/slint/widgets/widget-1.slint")).unwrap();
    // The first column's names of the table under `heading`, each up to its arguments.
    let names = |heading: &str| -> Vec<String> {
        let section = guide.split(&format!("\n{heading}\n")).nth(1).unwrap_or_else(|| panic!("no {heading}")).split("\n#").next().unwrap();
        section.lines().filter_map(|l| l.strip_prefix("| `")).map(|l| l.split(['`', '(']).next().unwrap().to_string()).collect()
    };
    assert_eq!(names("### In"), widgets::INPUTS);
    assert_eq!(names("### Out"), widgets::OUTPUTS);
    assert_eq!(names("### Called by the host"), widgets::CALLED);
    let stop: Vec<String> = library.split("export struct Stop {").nth(1).unwrap().split('}').next().unwrap().split(',').map(|f| f.split(':').next().unwrap().trim().to_string()).collect();
    assert_eq!(names("### Focus stops"), stop);
    let globals = library.split("export global Theme {").nth(1).unwrap().split('}').next().unwrap();
    let theme: Vec<String> = regex::Regex::new(r"in property <[^>]+> ([a-z-]+)").unwrap().captures_iter(globals).map(|c| c[1].to_string()).collect();
    assert_eq!(names("### Theme"), theme);
    for (limit, most) in [
        ("Bytes in a widget file, and in each file it imports", widgets::MOST_BYTES),
        ("Widget files in a `widgets/` folder", widgets::MOST_FILES as u64),
        ("Bytes of other files (images) in a `widgets/` folder", widgets::MOST_IMAGES),
        ("Bytes in one image", widgets::MOST_IMAGE),
        ("Pixels in one image (PNG or JPEG, read from its header)", widgets::MOST_PIXELS),
        ("Elements a widget can make, repeated ones counted through every level", widgets::MOST_ELEMENTS as u64),
        ("Bytes in a text the widget builds (a path's `commands` too)", widgets::MOST_TEXT as u64),
        ("Bytes in a value text it is given (a longer one is cut)", widgets::MOST_VALUE_TEXT as u64),
        ("Bound parameters", oscairn_layout::WIDGET_PARAMS as u64),
        ("Focus stops", widgets::MOST_STOPS as u64),
        ("Milliseconds for a frame at the widget's size", widgets::MOST_FRAME.as_millis() as u64),
        ("Widgets on one page", widgets::CACHED as u64),
    ] {
        assert!(guide.contains(&format!("\n| {limit} | {most} |\n")), "the guide's limits: {limit} is {most}");
    }
    let allowed: Vec<String> = widgets::ALLOWED_ELEMENTS.iter().map(|(name, _)| name.to_string()).collect();
    let listed: Vec<String> = guide
        .split("\n### What a widget may be made of\n")
        .nth(1)
        .unwrap()
        .split("\n\n")
        .find(|t| t.starts_with("- "))
        .unwrap()
        .lines()
        .map(|l| l.trim_start_matches("- ").trim_matches('`').to_string())
        .collect();
    assert_eq!(listed, allowed, "the guide's allowed elements");
    let calls = guide.split("\n### What a widget may be made of\n").nth(1).unwrap().split("```\n").nth(1).unwrap();
    assert_eq!(calls.lines().collect::<Vec<_>>(), widgets::ALLOWED_CALLS, "the guide's allowed functions");
    let example = std::fs::read_to_string(root.join("sdk/rust/examples/sine/Layouts/widgets/envelope.slint")).unwrap();
    // Windows checkouts may turn LF into CRLF.
    assert!(guide.replace("\r\n", "\n").contains(&format!("```slint\n{}```", example.replace("\r\n", "\n"))), "the guide's example is the SDK's envelope.slint");
}

/// A layout that gives a key twice is refused by the widget check as the layout check refuses it: no reader takes
/// another widget than the one checked (serde_json takes the last of a key, the shell's reader the first, #722).
#[test]
fn the_check_refuses_a_key_given_twice() {
    let dir = scratch("twice");
    std::fs::write(dir.join("widgets/ok.slint"), format!("{HEAD}export component W inherits OscairnWidget {{ }}\n")).unwrap();
    let file = layout(&dir, &[("ok.slint", "W")]);
    let text = std::fs::read_to_string(&file).unwrap().replace("\"source\":", "\"source\":\"widgets/evil.slint\",\"source\":");
    std::fs::write(&file, text).unwrap();
    let (passed, lines) = widgets::check_layout(&file);
    assert!(!passed && lines == ["FAIL: widgets of check.json: the layout cannot be read: /pages/0/elements/0 has \"source\" twice"], "{lines:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The check's own limit on Windows: a process that took it cannot allocate past 256 MiB. The test runs itself again as the
/// child, so that this process is not limited.
#[test]
#[cfg(windows)]
fn the_check_limits_its_own_memory_on_windows() {
    const CHILD: &str = "OSCAIRN_TEST_WIDGET_LIMIT";
    if std::env::var_os(CHILD).is_some() {
        widgets::limit_memory().unwrap();
        let small = Vec::<u8>::new().try_reserve_exact(64 << 20).is_ok();
        let big = Vec::<u8>::new().try_reserve_exact(600 << 20).is_ok();
        std::process::exit(if small && !big { 42 } else { 43 });
    }
    let me = std::env::current_exe().unwrap();
    let status = std::process::Command::new(me).args(["--exact", "tests::widget_check::the_check_limits_its_own_memory_on_windows"]).env(CHILD, "1").status().unwrap();
    assert_eq!(status.code(), Some(42), "64 MiB is given and 600 MiB refused");
}

/// A name the package gives never makes a line of its own: what reads the check's lines would take it for a finding.
#[test]
fn a_line_break_in_a_name_forges_no_finding() {
    let dir = scratch("forged");
    std::fs::write(dir.join("widgets/w.slint"), format!("{HEAD}export component W inherits OscairnWidget {{ }}\n")).unwrap();
    let (passed, lines) = widgets::check_layout(&layout(&dir, &[("w.slint", "W)\nok: widget forged ("), ("w.slint", "W")]));
    assert!(!passed && lines.iter().all(|l| !l.contains('\n')) && lines.iter().filter(|l| l.starts_with("ok: ")).count() == 1, "{lines:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The install check's child is stopped at its memory limit on every platform (RLIMIT_DATA holds on Linux only).
#[test]
#[cfg(unix)]
fn an_install_check_over_its_memory_is_stopped() {
    use std::os::unix::fs::PermissionsExt;
    let _s = crate::tests::Screen::new();
    let data = scratch("memory");
    let id = format!("org.example.memory{}", std::process::id());
    let build = data.join("Plugins/clap").join(format!("{id}@1")).join("macos");
    std::fs::create_dir_all(build.join("Layouts/widgets")).unwrap();
    std::fs::write(build.join("Layouts/widgets/w.slint"), format!("{HEAD}export component W inherits OscairnWidget {{ }}\n")).unwrap();
    layout(&build.join("Layouts"), &[("w.slint", "W")]);
    let program = data.join(format!("hog-{id}.sh"));
    std::fs::write(&program, "#!/bin/sh\nexec python3 -c 'import time; x = bytearray(600 << 20); x[::4096] = b\"1\" * len(x[::4096]); time.sleep(30)'\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let t = std::time::Instant::now();
    let (refused, _) = widgets::check_installed(&data, &program);
    // Stopped by the shell past the limit, or on Linux by RLIMIT_DATA first (the child's allocation fails).
    let stopped = |r: &String| r.starts_with(&format!("{id} 1: widgets/w.slint: the widget check ")) && (r.ends_with("used more than 256 MiB") || (cfg!(target_os = "linux") && r.contains("ended abnormally")));
    assert!(refused.len() == 1 && stopped(&refused[0]), "{refused:#?}");
    assert!(t.elapsed() < std::time::Duration::from_secs(4), "{:?}", t.elapsed());
    std::fs::remove_dir_all(data).unwrap();
}

/// The owner's compile rule (RFC 0051, 2026-12-15): a widget is never compiled in the shell without the install check's
/// pass for its file and this host's build (its page shows the fallback and asks for a check); one that passed is
/// compiled while the shell is idle, ahead of its page, up to the cache's eight; the idle compile waits for the person to
/// pause.
#[test]
#[cfg(unix)]
fn a_widget_is_compiled_only_after_its_check_and_only_while_idle() {
    use std::os::unix::fs::PermissionsExt;
    let _s = crate::tests::Screen::new();
    widgets::reset();
    widgets::UNCHECKED_ALLOWED.with(|u| u.set(false));
    let data = scratch("rule");
    let id = format!("org.example.rule{}", std::process::id());
    let build = data.join("Plugins/clap").join(format!("{id}@2")).join("macos");
    std::fs::create_dir_all(build.join("Layouts/widgets")).unwrap();
    std::fs::write(build.join("Layouts/widgets/w.slint"), format!("{HEAD}export component W inherits OscairnWidget {{ }}\n")).unwrap();
    layout(&build.join("Layouts"), &[("w.slint", "W")]);
    let widget = crate::plugin_layout::Widget {
        source: "widgets/w.slint".into(),
        component: "W".into(),
        api: 1,
        params: vec![],
        knobs: vec![],
        selection: None,
        data: vec![],
        place: crate::plugin_layout::Place { x: 0, y: 0, w: 1, h: 1 },
        items: 0..0,
        labels: 0..0,
        tab: None,
    };
    let layouts = build.join("Layouts");
    // Unchecked: its fallback, and a check asked for.
    let _ = widgets::take_installed();
    match widgets::look(&id, "2", Some(&layouts), &widget) {
        widgets::Look::Fallback(why) => assert!(why.starts_with("not checked yet"), "{why}"),
        _ => panic!("an unchecked widget was offered to compile"),
    }
    assert!(widgets::take_installed(), "the page asked for a check");
    // Checked: it passed, and is compiled ahead of its page while the shell is idle.
    let program = data.join("check.sh");
    std::fs::write(&program, "#!/bin/sh\necho 'ok: widget check.json/pages/0/elements/0 widgets/w.slint (W) compiles'\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (_, passed) = widgets::check_installed(&data, &program);
    widgets::precompile(passed);
    widgets::input();
    assert!(!widgets::quiet(), "the idle compile waits while the person acts");
    assert!(widgets::idle(), "one compiled");
    assert!(matches!(widgets::look(&id, "2", Some(&layouts), &widget), widgets::Look::Ready(_)), "drawn at once when its page opens");
    // Changed since its check: not compiled again until checked again.
    std::fs::write(build.join("Layouts/widgets/w.slint"), format!("{HEAD}export component W inherits OscairnWidget {{ }}\n// changed\n")).unwrap();
    assert!(matches!(widgets::look(&id, "2", Some(&layouts), &widget), widgets::Look::Fallback(_)));
    std::fs::remove_dir_all(data).unwrap();
}

/// Repeating over `root.values` is counted by the widget's bound parameter count, not the 128 cap (#716): a widget that
/// makes 8 elements per value passes when bound to 4 parameters (33 <= 1000) and is refused when bound to 128 (1025 > 1000).
#[test]
fn for_values_counts_by_bound_parameters() {
    let dir = scratch("bound-count");
    let w = dir.join("widgets");
    let slint = format!(
        "{HEAD}export component RepeatEight inherits OscairnWidget {{\n\
            in property <[float]> values;\n\
            for v in root.values: Rectangle {{\n\
                Rectangle {{ }} Rectangle {{ }} Rectangle {{ }} Rectangle {{ }}\n\
                Rectangle {{ }} Rectangle {{ }} Rectangle {{ }}\n\
            }}\n\
        }}\n"
    );
    std::fs::write(w.join("eight.slint"), &slint).unwrap();
    let make_layout = |name: &str, count: usize| {
        let params: Vec<_> = (1..=count).map(|id| json!({"id": id})).collect();
        let text = json!({
            "format": "oscairn.layout", "version": 2,
            "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
            "pages": [{"id": "p", "elements": [{
                "element": "widget", "source": "widgets/eight.slint", "component": "RepeatEight", "api": 1,
                "parameters": params,
                "fallback": {"element": "knob", "parameter": {"id": 1}},
                "place": {"x": 0, "y": 0, "w": 12, "h": 4}
            }]}]
        });
        let file = dir.join(name);
        std::fs::write(&file, text.to_string()).unwrap();
        file
    };
    let (ok_small, lines_small) = widgets::check_layout(&make_layout("small.json", 4));
    assert!(ok_small, "4 bound params * 8 elements passes: {lines_small:#?}");
    let (ok_big, lines_big) = widgets::check_layout(&make_layout("big.json", 128));
    assert!(!ok_big && lines_big.iter().any(|l| l.contains("more than 1000")), "128 bound params * 8 elements refused: {lines_big:#?}");
    // The same through the parameters' names, refused before one is made.
    std::fs::write(w.join("eight.slint"), slint.replace("<[float]> values", "<[string]> names").replace("root.values", "root.names")).unwrap();
    let (ok_names, lines_names) = widgets::check_layout(&make_layout("names.json", 128));
    assert!(!ok_names && lines_names.iter().any(|l| l.contains("it can make about")), "128 names * 8 elements refused: {lines_names:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// #732: a plugin installed in the store (`Plugins/clap/<id>@<version>/`) draws its widget in Part Edit with the real
/// engine: the page's widget is keyed by the version `graph.get` gives, the install check's verdict by the store
/// folder's, and the two are the same. Before the engine sent the version every store widget was "not checked yet" and
/// drew its fallback. Needs OSCAIRN_ENGINE and OSCAIRN_TEST_PLUGIN (the Basic Synth's build), which ctest gives.
#[test]
#[cfg(unix)]
fn a_store_plugins_widget_draws_in_part_edit_with_the_real_engine() {
    use crate::tests::{run_shell_until, RealEngine, Screen};
    use slint::{ComponentHandle, Model};
    use std::os::unix::fs::PermissionsExt;
    let Some(build) = std::env::var_os("OSCAIRN_TEST_PLUGIN").map(PathBuf::from) else {
        eprintln!("a_store_plugins_widget_draws_in_part_edit_with_the_real_engine: skipped, OSCAIRN_TEST_PLUGIN is not set");
        return;
    };
    let Some(engine) = RealEngine::start("store-widget", &[]) else {
        eprintln!("a_store_plugins_widget_draws_in_part_edit_with_the_real_engine: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    // The shell against the engine, once it has reopened the last Performance (which makes the graph anew).
    let mut screen = Screen::sized(1280, 720);
    let (tx, events) = std::sync::mpsc::channel();
    crate::shell::start(0, &screen.ui, engine.socket.clone(), &crate::profile::Profile::load(Some("fantom-07")).unwrap(), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    run_shell_until(&events, || !screen.ui.global::<crate::Bar>().get_performance().is_empty());
    let id = "org.oscairn.basic-synth";
    // The Performance the engine starts with plays the Basic Synth too: its parts and plugins go, so the store's is the
    // only one.
    let start = engine.call("graph.get", json!({}));
    for p in start["parts"].as_array().unwrap() {
        engine.call("parts.remove", json!({"part": p["id"]}));
    }
    for n in start["nodes"].as_array().unwrap() {
        engine.call("graph.remove", json!({"node": n["id"]}));
    }
    // The plugin's version, as the engine reads it from the build.
    let node = engine.call("graph.add", json!({"path": build, "pluginId": id}))["node"].clone();
    let graph = engine.call("graph.get", json!({}));
    let version = graph["nodes"].as_array().unwrap().iter().find(|n| n["id"] == node).map(|n| n["plugin"]["version"].clone()).unwrap();
    let version = version.as_str().filter(|v| !v.is_empty()).unwrap_or_else(|| panic!("graph.get gives no plugin version: {graph}"));
    engine.call("graph.remove", json!({"node": node}));
    // Installed in the store: the build, and a layout with a widget over its first four parameters.
    let data = engine.home.join("data");
    let store = data.join("Plugins/clap").join(format!("{id}@{version}")).join("platform");
    std::fs::create_dir_all(store.join("Layouts/widgets")).unwrap();
    let path = store.join(build.file_name().unwrap());
    std::fs::copy(&build, &path).unwrap();
    std::fs::write(store.join("Layouts/widgets/adsr.slint"), fixture("adsr.slint")).unwrap();
    let node = engine.call("graph.add", json!({"path": path, "pluginId": id, "name": "Store synth"}))["node"].as_u64().unwrap();
    let params: Vec<serde_json::Value> = engine.call("params.list", json!({"node": node}))["parameters"].as_array().unwrap().iter().take(4).map(|p| json!({"id": p["id"]})).collect();
    let page = json!({"format": "oscairn.layout", "version": 2, "screen": {"mode": "full", "min": {"width": 300, "height": 150}},
        "pages": [{"id": "env", "title": "Envelope", "elements": [{"element": "widget", "source": "widgets/adsr.slint", "component": "Adsr", "api": 1,
            "parameters": params, "fallback": {"element": "knob", "label": "Attack", "parameter": params[0]}, "place": {"x": 0, "y": 0, "w": 12, "h": 5}}]}]});
    std::fs::write(store.join("Layouts/store.json"), page.to_string()).unwrap();
    let part = engine.call("parts.add", json!({"name": "Store"}))["part"].clone();
    engine.call("parts.insert", json!({"part": part, "index": 0, "node": node}));
    engine.call("graph.commit", json!({}));
    // Its widget checked as an install does (a stand-in for this program's check, which passes it).
    widgets::reset();
    widgets::UNCHECKED_ALLOWED.with(|u| u.set(false));
    let program = engine.home.join("check.sh");
    std::fs::write(&program, "#!/bin/sh\necho 'ok: widget store.json/pages/0/elements/0 widgets/adsr.slint (Adsr) compiles'\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (refused, passed) = widgets::check_installed(&data, &program);
    assert!(refused.is_empty() && passed.len() == 1, "{refused:?}");
    // Part Edit on the plugin's page: its widget drawn, not its fallback.
    crate::shell::goto(crate::shell::Screen::Play);
    run_shell_until(&events, || crate::shell::probe_edit(id, None) == Some(node));
    assert_eq!(crate::shell::probe_edit(id, None), Some(node), "Part Edit on the store plugin; the engine's log:\n{}", engine.log());
    widgets::precompile(passed);
    let ui = screen.ui.clone_strong();
    let places = || ui.global::<crate::WidgetState>().get_places().row_count();
    run_shell_until(&events, || {
        while widgets::idle() {}
        places() > 0
    });
    screen.frame();
    assert_eq!(places(), 1, "the store plugin's widget is drawn in Part Edit");
}

/// A text joined to itself grows without a loop (RFC 0051, Security): each way of doing it is refused before the widget
/// is drawn, also at a value its trial never gives; the texts a widget writes for its labels and paths are not.
#[test]
fn a_widget_builds_no_text_past_the_limit() {
    let dir = scratch("texts");
    let refused = |file: &str| widgets::compile_widget(&dir.join("widgets"), file, "W").err();
    let compiled = |k: String, text: &str| {
        std::fs::write(dir.join("widgets").join(&k), format!("{HEAD}{text}")).unwrap();
        refused(&k)
    };
    let body = |inner: &str| format!("export component W inherits OscairnWidget {{ in property <[float]> values; in property <[string]> texts; {inner} }}");
    let doubled = |first: &str| (1..30).fold(format!("property <string> t0: {first};"), |s, k| s + &format!(" property <string> t{k}: t{0} + t{0};", k - 1));
    let grows = [
        body(&format!("{} Text {{ text: t29; }}", doubled("\"x\""))),
        body(&format!("{} Text {{ text: values[0] == 0.123 ? t29 : \"\"; }}", doubled("texts[0]"))),
        // From the parameters' names, as from their value texts.
        format!(
            "export component W inherits OscairnWidget {{ in property <[float]> values; in property <[string]> names; {} Text {{ text: values[0] == 0.123 ? t29 : \"\"; }} }}",
            doubled("names[0]")
        ),
        // Built only to be measured.
        body(&format!("{} Rectangle {{ width: t29.character-count * 1px; }}", doubled("\"x\""))),
        body("property <string> s: \"x\"; TouchArea { clicked => { s = s + s; } }"),
        body("property <string> s: \"x\"; TouchArea { clicked => { s += s; } }"),
        body("property <string> s: \"x\"; property <string> longer: s + \"x\"; changed values => { s = longer; }"),
        body("property <string> s: \"x\"; property <string> twin <=> s; TouchArea { clicked => { s = twin + \"x\"; } }"),
        body("property <string> s: \"x\"; TouchArea { clicked => { let twice = s + s; s = twice; } }"),
        body("property <string> s: \"x\"; pure function twice(t: string) -> string { return t + t; } TouchArea { clicked => { s = twice(s); } }"),
        body("property <{t: string}> s: {t: \"x\"}; TouchArea { clicked => { s.t = s.t + s.t; } }"),
        body("property <[string]> s: [\"x\"]; for t in s: TouchArea { clicked => { t = t + t; } }"),
        body("property <string> s: \"x\"; TouchArea { clicked => { s = s.replace-all(\"x\", \"xx\"); } }"),
        body("Text { text: values[0].to-fixed(values[0] * 100000000); }"),
        body("Text { text: values[0].to-precision(100000000); }"),
        // Through a component of its own, from one instance to the next.
        format!(
            "component Twice {{ in property <string> t; out property <string> both: t + t; }}\n{}",
            body(&(1..30).fold("a0 := Twice { t: \"x\"; }".to_string(), |s, k| s + &format!(" a{k} := Twice {{ t: a{}.both; }}", k - 1)))
        ),
    ];
    for (k, text) in grows.iter().enumerate() {
        let why = compiled(format!("grows{k}.slint"), text).unwrap_or_else(|| panic!("it was not refused:\n{text}"));
        assert!(why.starts_with(&format!("grows{k}.slint:")) && why.contains("a text of more than 65536 bytes"), "{why}\n{text}");
    }
    let fine = [
        body("Text { text: texts[0] + \" / \" + texts[1] + \" (\" + (values[0] * 100).to-fixed(1) + \"%)\"; }"),
        // The same property name on a component and on the text in it is not one text feeding itself.
        format!("component Tag {{ in property <string> text; Text {{ text: root.text + \" Hz\"; }} }}\n{}", body("Tag { text: texts[0] + \":\"; } Tag { text: \"b\"; }")),
        body("for name[i] in [\"A\", \"B\"]: Text { text: name + \" \" + i + \": \" + texts[i]; }"),
        body("property <string> mode: \"low\"; Text { text: \"Mode: \" + mode; } TouchArea { clicked => { mode = mode == \"low\" ? \"high\" : \"low\"; } }"),
        body("pure function label(t: string) -> string { return t + \":\"; } Text { text: label(texts[0]) + label(\"b\"); }"),
        body("Path { commands: \"M 0 \" + values[0] * 100 + \" L 50 \" + values[1] * 100 + \" L 100 \" + values[2] * 100; stroke: Theme.accent; }"),
        body("Text { text: texts[0].to-uppercase().replace-all(\"DB\", \"dB\"); }"),
    ];
    for (k, text) in fine.iter().enumerate() {
        assert_eq!(compiled(format!("fine{k}.slint"), text), None, "{text}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A plugin's value text longer than the limit reaches a widget cut, at a character's edge.
#[test]
fn a_long_value_text_reaches_a_widget_cut() {
    assert_eq!(widgets::cut(&("a".to_string() + &"\u{e9}".repeat(400))), "a".to_string() + &"\u{e9}".repeat(127));
    assert_eq!(widgets::cut("1 dB"), "1 dB");
}

/// Sixteen placements of the same (source, component) with the same parameters compile and check the widget once (#951):
/// a layout like classical-organ's (16 division pages, each showing `StopTabs`) finishes within the check's time.
/// Without the cache, 16 compilations + 16 trials take 2 s+; with it, one compilation + one trial runs once.
#[test]
fn identical_placements_compile_once() {
    let dir = scratch("dedup");
    // A widget that repaints whole: its single rectangle covers everything.
    let whole = "import { OscairnWidget, Theme, Stop } from \"@oscairn/widget-1.slint\";\n\
         export component W inherits OscairnWidget { in property <[float]> values; \
         out property <[Stop]> stops: [{ x: 0, y: 0, w: 1, h: 1, label: \"A\", kind: \"value\", index: 0 }]; \
         Rectangle { opacity: 0.5 + root.values[0] / 2; background: Theme.ink; } }\n";
    std::fs::write(dir.join("widgets/w.slint"), whole).unwrap();
    let pairs: Vec<(&str, &str)> = (0..16).map(|_| ("w.slint", "W")).collect();
    let file = layout(&dir, &pairs);
    let t = std::time::Instant::now();
    let (passed, lines) = widgets::check_layout(&file);
    let took = t.elapsed();
    assert!(passed, "{lines:#?}");
    let ok_lines: Vec<&String> = lines.iter().filter(|l| l.starts_with("ok: ")).collect();
    assert_eq!(ok_lines.len(), 16, "each placement reported: {lines:#?}");
    // Every placement gets the whole-repaint warning: the cached result is reused.
    let whole_warnings = lines.iter().filter(|l| l.contains("repaints the whole widget")).count();
    assert_eq!(whole_warnings, 16, "every placement gets the warning from the cached result: {lines:#?}");
    // With the cache, 16 identical placements finish well under the time one compilation + trial takes 16 times.
    assert!(took < std::time::Duration::from_secs(2), "16 identical placements in {took:?}, expected under 2 s with dedup");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A widget that declares `in property <[string]> names` receives the bound parameters' names (#951); a widget
/// without it keeps working unchanged.
#[test]
fn a_widget_receives_names_when_declared() {
    let dir = scratch("names");
    // A widget that declares `names` and reads names[0] into a text: the trial sets sample names, and the widget
    // compiles and draws with them.
    let with_names = format!(
        "{HEAD}export component W inherits OscairnWidget {{ in property <[string]> names; in property <[float]> values; \
         Text {{ text: root.names.length > 0 ? root.names[0] : \"none\"; color: Theme.ink; }} }}\n"
    );
    // A widget without `names`: only `values`.
    let without_names = format!("{HEAD}export component Plain inherits OscairnWidget {{ in property <[float]> values; }}\n");
    std::fs::write(dir.join("widgets/named.slint"), &with_names).unwrap();
    std::fs::write(dir.join("widgets/plain.slint"), &without_names).unwrap();
    let file = layout(&dir, &[("named.slint", "W"), ("plain.slint", "Plain")]);
    let (passed, lines) = widgets::check_layout(&file);
    assert!(passed, "both pass: {lines:#?}");
    assert_eq!(lines.iter().filter(|l| l.starts_with("ok: ")).count(), 2, "{lines:#?}");
    // The widget with `names` compiles and its properties include `names`.
    let d = widgets::compile_widget(dir.join("widgets").as_ref(), "named.slint", "W").unwrap();
    assert!(d.properties().any(|(n, _)| n == "names"), "the widget declares names");
    // The widget without `names` compiles and has no `names` property.
    let d2 = widgets::compile_widget(dir.join("widgets").as_ref(), "plain.slint", "Plain").unwrap();
    assert!(!d2.properties().any(|(n, _)| n == "names"), "plain has no names");
    std::fs::remove_dir_all(dir).unwrap();
}

/// #983: A plugin widget importing `@oscairn/controls-1.slint` compiles cleanly and passes `check_layout`
/// with zero errors and zero fixed-color warnings.
#[test]
fn controls_library_imports_pass_widget_check() {
    let dir = scratch("controls-lib");
    let src = r#"import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
import {
    Drag, DragXY, CurvePlot, PlotPoint, PlotHandle, ZoneMap, ZoneBox,
    ToggleSwitch, LedButton, PillToggle, HBar, BiBar, VBar, StageCard,
    XYPad, StepBar, LevelMeter, GrMeter, WaveView, StepDial, ModSlot, KeyStrip,
    VisualGridPicker, VisualGridItem
} from "@oscairn/controls-1.slint";

export component ControlsDemo inherits OscairnWidget {
    in property <[float]> values;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: 0.25, h: 1, label: "A", kind: "value", index: 0 },
        { x: 0.25, y: 0, w: 0.25, h: 1, label: "B", kind: "value", index: 1 },
        { x: 0.5, y: 0, w: 0.25, h: 1, label: "C", kind: "value", index: 2 },
        { x: 0.75, y: 0, w: 0.25, h: 1, label: "D", kind: "value", index: 3 },
    ];
    callback set(int, float);
    callback begin(int);
    callback end(int);

    Rectangle { background: Theme.background; }
    CurvePlot {
        x: 4px; y: 4px; width: 160px; height: 80px;
        points: [{ x: 0, y: 0 }, { x: 0.25, y: 1 }, { x: 0.6, y: 0.5 }, { x: 1, y: 0 }];
        handles: [{ x: 0.25, y: 1, label: "A", active: true, focused: false }];
        drag-move(i, nx, ny) => { root.set(0, nx); }
    }
    ZoneMap {
        x: 170px; y: 4px; width: 160px; height: 80px;
        zones: [{ low-key: 36, high-key: 60, low-vel: 0, high-vel: 127, label: "Bass", selected: true, color-index: 0 }];
    }
    StageCard {
        x: 4px; y: 90px; width: 160px; height: 80px;
        title: "Filter";
        active: true;
        HBar { x: 6px; y: 6px; width: 148px; value: root.values[0]; label: "Cutoff"; }
        BiBar { x: 6px; y: 38px; width: 148px; value: root.values[1]; label: "Env"; }
    }
    ToggleSwitch { x: 170px; y: 90px; width: 100px; checked: true; label: "Sync"; }
    LedButton { x: 170px; y: 122px; width: 100px; on: true; label: "Drive"; }
    PillToggle { x: 276px; y: 90px; width: 54px; active: true; label: "Solo"; }
    VBar { x: 336px; y: 4px; width: 32px; height: 90px; value: root.values[2]; label: "Mix"; }
    XYPad { x: 374px; y: 4px; width: 80px; height: 80px; x-value: root.values[0]; y-value: root.values[1]; }
    StepBar { x: 460px; y: 4px; width: 100px; height: 60px; values: [0.2, 0.5, 0.8, 0.4]; }
    LevelMeter { x: 566px; y: 4px; height: 80px; peak: 0.7; rms: 0.5; }
    GrMeter { x: 588px; y: 4px; height: 80px; reduction: 0.3; }
    WaveView { x: 460px; y: 70px; width: 140px; height: 50px; peaks: [0.2, 0.6, 0.9, 0.5, 0.3]; }
    StepDial { x: 374px; y: 90px; width: 70px; height: 76px; labels: ["16'", "8'", "4'"]; value: 1; }
    ModSlot { x: 170px; y: 158px; width: 220px; source: "LFO 1"; target: "Cutoff"; depth: 0.65; }
    KeyStrip { x: 400px; y: 130px; width: 200px; height: 36px; low-key: 48; high-key: 72; root-key: 60; }
}
"#;
    std::fs::write(dir.join("widgets/controls_demo.slint"), src).unwrap();
    let file = layout(&dir, &[("controls_demo.slint", "ControlsDemo")]);
    let (passed, lines) = widgets::check_layout(&file);
    assert!(passed, "controls-1.slint widget must pass check_layout: {lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("ok: ")), "expected ok line: {lines:#?}");
    assert!(!lines.iter().any(|l| l.contains("fixed color")), "must have no fixed-color warnings: {lines:#?}");
    std::fs::remove_dir_all(dir).unwrap();
}
