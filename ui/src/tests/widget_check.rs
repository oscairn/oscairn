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
    // Each case: its file, its component, its text and the words of its refusal.
    let body = |inner: &str| format!("{HEAD}export component W inherits OscairnWidget {{ {inner} }}\n");
    let cases: Vec<(String, &str, String, &str)> = vec![
        ("timer.slint".into(), "Ticks", fixture("timer.slint"), "timer"),
        ("many.slint".into(), "Many", fixture("many.slint"), "more than 1000"),
        ("nested.slint".into(), "Nested", fixture("nested.slint"), "more than 1000"),
        ("broken.slint".into(), "Broken", fixture("broken.slint"), "nothing"),
        ("bounds.slint".into(), "Bounds", fixture("bounds.slint"), "not inside the widget"),
        ("popup.slint".into(), "W", body("p := PopupWindow { } TouchArea { clicked => { p.show(); } }"), "popup"),
        ("input.slint".into(), "W", body("TextInput { }"), "TextInput"),
        ("inherits.slint".into(), "W", format!("{HEAD}component Box inherits FocusScope {{ }}\nexport component W inherits OscairnWidget {{ Box {{ }} }}\n"), "may not have a FocusScope"),
        ("focus.slint".into(), "W", body("FocusScope { key-pressed(e) => { accept } }"), "may not have a FocusScope"),
        ("drag.slint".into(), "W", body("DragArea { }"), "may not have a DragArea"),
        ("drop.slint".into(), "W", body("DropArea { }"), "may not have a DropArea"),
        ("url.slint".into(), "W", body("Image { source: @image-url(\"https://example.org/x.png\"); }"), "image"),
        ("outside.slint".into(), "W", body("Image { source: @image-url(\"../x.png\"); }"), "image"),
        ("font.slint".into(), "W", format!("import \"face.ttf\";\n{}", body("")), "font"),
        ("unbounded.slint".into(), "W", format!("{HEAD}export component W inherits OscairnWidget {{ in property <int> n; for i in n: Rectangle {{ }} }}\n"), "more than 1000"),
        ("grow.slint".into(), "W", body("property <[int]> a; TouchArea { clicked => { a.push(1); } }"), "ArrayPush"),
        ("large.slint".into(), "W", body(&format!("/* {} */", "x".repeat(17 * 1024))), "larger than 16384"),
        ("absent.slint".into(), "W", String::new(), "Cannot find requested import"),
        // The allow list (#722): Slint's std-widgets, which carry text input, focus and popups inside; input beyond a touch;
        // a second window; animations that never end; the clock and the log.
        ("lineedit.slint".into(), "W", format!("import {{ LineEdit }} from \"std-widgets.slint\";\n{}", body("LineEdit { }")), "may not have a"),
        ("combobox.slint".into(), "W", format!("import {{ ComboBox }} from \"std-widgets.slint\";\n{}", body("ComboBox { model: [\"a\"]; }")), "may not"),
        ("button.slint".into(), "W", format!("import {{ Button }} from \"std-widgets.slint\";\n{}", body("b := Button { clicked => { b.focus(); } }")), "may not"),
        ("slider.slint".into(), "W", format!("import {{ Slider }} from \"std-widgets.slint\";\n{}", body("Slider { }")), "may not have a"),
        ("move.slint".into(), "W", body("WindowMoveArea { }"), "may not have a WindowMoveArea"),
        ("window.slint".into(), "W", body("Window { }"), "may not have a WindowItem"),
        ("flick.slint".into(), "W", body("Flickable { }"), "may not have a Flickable"),
        ("swipe.slint".into(), "W", body("SwipeGestureHandler { }"), "may not have a SwipeGestureHandler"),
        ("forever.slint".into(), "W", body("r := Rectangle { x: 10px; animate x { duration: 1s; iteration-count: -1; } }"), "an animation that never ends"),
        ("tick.slint".into(), "W", body("Rectangle { x: mod(animation-tick() / 1ms, 100) * 1px; }"), "may not call AnimationTick"),
        ("debug.slint".into(), "W", body("TouchArea { clicked => { debug(\"x\"); } }"), "may not call Debug"),
        ("named.slint".into(), "Other", body(""), "No exported type called 'Other'"),
    ];
    std::fs::write(w.join("face.ttf"), b"not really a font").unwrap();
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
    let guide = std::fs::read_to_string(root.join("docs/developing/plugins/layout-widgets.md")).unwrap().replace("\r\n", "\n");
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
    let s = crate::tests::Screen::new();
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
    widgets::precompile(&s.ui, passed);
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
    std::fs::write(w.join("eight.slint"), slint).unwrap();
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
    widgets::precompile(&screen.ui, passed);
    let ui = screen.ui.clone_strong();
    let places = || ui.global::<crate::WidgetState>().get_places().row_count();
    run_shell_until(&events, || {
        while widgets::idle() {}
        places() > 0
    });
    screen.frame();
    assert_eq!(places(), 1, "the store plugin's widget is drawn in Part Edit");
}
