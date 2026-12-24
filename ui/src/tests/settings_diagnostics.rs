// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Diagnostics page and the support file (RFC 0038, #147), by the dial and presses alone: what is shown
//! of the logs, what goes into the file and what never does.

use super::library::{info, labels, rows, value_of};
use super::settings::Rig;
use super::settings_fake::Settings as Fake;
use super::*;
use crate::settings_app::{Id, Outcome};
use crate::support::{self, Part};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const KEY: &str = "c0ffee5ec2e7c0ffee5ec2e7";
const MARKER: &str = "Marker Song Nobody Should See";

fn put(file: PathBuf, text: impl AsRef<[u8]>) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn home() -> String {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap()
}

/// A device that has had its troubles: two plugins that missed blocks, an earlier start with an error, a key, a Performance
/// saved and open, packages.
fn rig(name: &str) -> Rig {
    let mut e = Fake::new();
    e.graph = json!({"nodes": [{"id": 1, "name": "Lead", "enabled": true, "plugin": {"id": "org.example.slow", "name": "Slow", "version": "1.2.0", "path": format!("{}/Plugins/Slow.clap", home())}}]});
    e.performance = json!({"id": "perf-1", "name": MARKER, "unsaved": false});
    e.installed_packages = vec![json!({"id": "org.example.slow", "name": "Slow", "version": "1.2.0", "kind": "plugin", "repository": "https://ann:hunter2@packages.example.org/index", "sha256": "ab12", "signers": ["30fa782829102c18"]})];
    let r = Rig::new(name, None, e);
    let (log, data) = (r.config.join("log"), r.config.join("data"));
    let now = oscairn_log::now();
    let line = |ago: f64, level: &str, text: &str| format!("+{:.3} {level} engine[7]: {text}\n", now - ago);
    let slow = [line(130., "W", "plugin org.example.slow missed 5 blocks"), line(130., "W", "plugin org.example.slow missed 7 blocks"), line(1., "W", "plugin org.example.other missed 1 blocks")].concat();
    put(log.join("problems.log"), &slow);
    put(log.join("engine.log"), format!("{slow}{}", line(1., "I", &format!("reading {}/Music/take.wav", home()))));
    put(log.join("worker-org.example.slow.log"), b"+1.000 I worker-org.example.slow[9]: \x1b[2J\xff\xfe hello\n");
    put(data.join("Logs/system.log"), "# boot 0123456789ab, Oscairn 0.1.0\n+40.000 E engine[3]: the audio device went away\n");
    put(data.join("Logs/boots/0123456789ab/engine.log"), "+39.000 I engine[3]: before it went\n");
    put(data.join("Logs/apps/org.example.app.log"), "an app's own words");
    put(data.join("Keys/mine.key"), KEY);
    put(data.join("measurements.json"), "{\"measured\":1}");
    put(data.join("assets/ab/sample.wav"), vec![0; 5000]);
    put(data.join("Performances/Song.oscairn/performance.json"), json!({"format": "oscairn.performance", "info": {"id": "perf-1", "name": MARKER}}).to_string());
    put(data.join("Performances/Other.oscairn/performance.json"), json!({"info": {"id": "perf-2", "name": "Another"}}).to_string());
    r
}

fn open(r: &mut Rig) {
    r.page(Id::Diagnostics);
}

/// Out of a level: the first Cancel drops the cursor, as on every list.
fn back(r: &mut Rig) {
    r.act(Action::Cancel(None));
    assert_eq!(r.act(Action::Cancel(None)), Outcome::Stay);
}

/// The support file saved in the test's folder, by the dial: the file's bytes.
fn save(r: &mut Rig, to: &Path) -> Vec<u8> {
    r.c.set_files_dir(to.to_path_buf());
    r.press_row("Review and save");
    r.press_row("Save");
    r.press_row("Save here");
    std::fs::read(saved(to)).unwrap_or_else(|e| panic!("{e}: {:?}", r.danger_lines()))
}

fn saved(to: &Path) -> PathBuf {
    to.join(format!("{}.zip", support::name("")))
}

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize
}
fn u16_at(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap()) as usize
}
/// The zip's files, by its central directory.
fn unzip(b: &[u8]) -> Vec<(String, String)> {
    let end = b.len() - 22;
    assert_eq!(&b[end..end + 4], b"PK\x05\x06");
    let mut at = u32_at(b, end + 16);
    (0..u16_at(b, end + 10))
        .map(|_| {
            assert_eq!(&b[at..at + 4], b"PK\x01\x02");
            let (size, name, local) = (u32_at(b, at + 24), u16_at(b, at + 28), u32_at(b, at + 42));
            let n = String::from_utf8(b[at + 46..at + 46 + name].to_vec()).unwrap();
            at += 46 + name;
            let from = local + 30 + u16_at(b, local + 26);
            (n, String::from_utf8(b[from..from + size].to_vec()).unwrap())
        })
        .collect()
}
fn names(files: &[(String, String)]) -> Vec<&str> {
    files.iter().map(|f| f.0.as_str()).collect()
}
fn text_of<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
    files.iter().find(|f| f.0 == name).map(|f| f.1.as_str()).unwrap_or_else(|| panic!("{name} in {:?}", names(files)))
}

// The page says what there is: the versions, the space by kind, how many problems and missed blocks.
#[test]
fn the_page_shows_versions_storage_and_counts() {
    let mut r = rig("diag-top");
    open(&mut r);
    assert_eq!(r.c.path(), ["Settings", "Diagnostics"]);
    assert_eq!(labels(r.ui()), ["Versions", "Storage", "Recent problems", "Missed blocks, last 24 hours", "Debug logging until restart", "Create support file"]);
    assert!(value_of(r.ui(), "Versions").ends_with("engine 0.1.0-alpha.1"), "{}", value_of(r.ui(), "Versions"));
    assert_eq!(value_of(r.ui(), "Storage"), "3.0 GB free");
    assert_eq!(value_of(r.ui(), "Recent problems"), "4 ›");
    assert_eq!(value_of(r.ui(), "Missed blocks, last 24 hours"), "13 ›");
    r.press_row("Storage");
    let said = info(r.ui());
    assert!(said.contains(&"3.0 GB free of 8.0 GB".to_string()) && said.contains(&"Samples: 4.9 KB".to_string()), "{said:?}");
}

// A plugin's misses are against that plugin, in the minute they happened, a minute's lines together (#147's done-when).
#[test]
fn misses_are_shown_by_plugin_and_minute() {
    let mut r = rig("diag-misses");
    let minute = |ago: f64| ((oscairn_log::now() - ago) / 60.) as u64;
    let (then, before) = (minute(130.), minute(131.5));
    open(&mut r);
    r.press_row("Missed blocks, last 24 hours");
    assert_eq!(labels(r.ui()), ["org.example.other", "org.example.slow"], "the newest first");
    assert!(value_of(r.ui(), "org.example.slow").starts_with("12 blocks, ") && value_of(r.ui(), "org.example.slow").ends_with("minutes ago"), "{}", value_of(r.ui(), "org.example.slow"));
    r.press_row("org.example.slow");
    let said = info(r.ui()).join(" ");
    assert!([then, before].iter().any(|m| said.contains(&format!("12 blocks in minute {m} "))), "{said}, not in minute {then}");
    // Back is to the row it was opened from.
    back(&mut r);
    assert!(rows(r.ui()).iter().any(|x| x.cursor && x.label == "Missed blocks, last 24 hours"));
}

#[test]
fn a_miss_of_an_earlier_start_or_an_earlier_day_is_not_counted() {
    let line = |time| oscairn_log::Line { time, level: oscairn_log::Level::Warning, source: "engine".into(), text: "plugin a missed 2 blocks".into() };
    let problem = |time, earlier: Option<&str>| oscairn_log::Problem { line: line(time), earlier: earlier.map(String::from) };
    let all = [problem(90000., None), problem(89990., Some("0123456789ab")), problem(3000., None)];
    let found = support::misses(&all, 90000.);
    assert_eq!(found.iter().map(|m| (m.minute, m.blocks)).collect::<Vec<_>>(), [(1500, 2)]);
}

// The problems of this start and of the ones before, the newest first, each whole in the panel.
#[test]
fn problems_are_listed_with_when() {
    let mut r = rig("diag-problems");
    open(&mut r);
    r.press_row("Recent problems");
    assert_eq!(labels(r.ui()).last().unwrap(), "the audio device went away");
    assert_eq!(value_of(r.ui(), "the audio device went away"), "an earlier start");
    r.press_row("the audio device went away");
    assert!(info(r.ui()).contains(&"Error".to_string()) && info(r.ui()).contains(&"From engine, an earlier start".to_string()), "{:?}", info(r.ui()));
}

// Debug lines are kept only while the switch is on; it is there for the next look at the page.
#[test]
fn debug_logging_is_turned_on_and_off() {
    let mut r = rig("diag-debug");
    let log = r.config.join("log");
    open(&mut r);
    r.press_row("Debug logging until restart");
    assert!(oscairn_log::debug(&log));
    r.page(Id::About);
    open(&mut r);
    assert_eq!(value_of(r.ui(), "Debug logging until restart"), "On");
    r.press_row("Debug logging until restart");
    assert!(!oscairn_log::debug(&log));
    // Turned on in another window.
    oscairn_log::set_debug(&log, true).unwrap();
    r.page(Id::About);
    open(&mut r);
    assert_eq!(value_of(r.ui(), "Debug logging until restart"), "On");
}

// By default everything but the Performance; never the key, the user's folder, a password or an app's log.
#[test]
fn the_support_file_has_no_secrets_and_no_performance() {
    let mut r = rig("diag-file");
    let to = r.config.join("out");
    std::fs::create_dir_all(&to).unwrap();
    open(&mut r);
    r.press_row("Create support file");
    let bytes = save(&mut r, &to);
    assert!(r.said().starts_with("Saved as oscairn-support-desktop-"), "{}", r.said());
    let files = unzip(&bytes);
    assert_eq!(
        names(&files),
        [
            "support.json", "system.json", "logs/now/engine.log", "logs/now/worker-org.example.slow.log", "logs/system.log", "logs/boots/0123456789ab/engine.log", "plugins.json",
            "resources/status.json", "resources/misses.json", "resources/measurements.json", "packages.json"
        ]
    );
    let all = String::from_utf8_lossy(&bytes);
    for never in [KEY, MARKER, "hunter2", "ann:", "an app's own words", &home()] {
        let never: &str = never;
        assert!(!all.contains(never), "{never} is in it");
    }
    assert!(text_of(&files, "logs/now/engine.log").contains("reading ~/Music/take.wav"));
    assert!(text_of(&files, "packages.json").contains("https://packages.example.org/index"));
    let plugins: Value = serde_json::from_str(text_of(&files, "plugins.json")).unwrap();
    assert_eq!(plugins[0], json!({"id": "org.example.slow", "name": "Slow", "version": "1.2.0", "format": "clap", "on": true, "packageSha256": "ab12", "signers": ["30fa782829102c18"]}));
    let misses: Value = serde_json::from_str(text_of(&files, "resources/misses.json")).unwrap();
    assert_eq!((misses[1]["plugin"].as_str(), misses[1]["blocks"].as_u64()), (Some("org.example.slow"), Some(12)));
    let list: Value = serde_json::from_str(text_of(&files, "support.json")).unwrap();
    assert_eq!(list["format"], "oscairn.support");
    assert_eq!(support::crc32(b"123456789"), 0xcbf4_3926, "the checksum every zip reader holds it to");
    assert_eq!(list["parts"].as_array().unwrap().iter().map(|p| p["part"].as_str().unwrap()).collect::<Vec<_>>(), ["System", "Logs", "The open Performance's plugins", "Resources", "Installed packages"]);
}

// Each part turned off is absent, all of its files and its name in the list; the others stay. The Performance is there when
// it is turned on, the open one and no other.
#[test]
fn a_part_turned_off_is_absent() {
    for part in Part::ALL {
        let mut r = rig(&format!("diag-off-{part:?}"));
        let to = r.config.join("out");
        std::fs::create_dir_all(&to).unwrap();
        open(&mut r);
        r.press_row("Create support file");
        let row = labels(r.ui()).into_iter().find(|l| l.starts_with(part.title()) && (part != Part::Performance || l.contains("itself"))).unwrap();
        r.press_row(&row); // the ones on go off; the Performance, off, goes on
        let files = unzip(&save(&mut r, &to));
        let of = |p: Part| match p {
            Part::System => "system.json",
            Part::Logs => "logs/",
            Part::Plugins => "plugins.json",
            Part::Resources => "resources/",
            Part::Packages => "packages.json",
            Part::Performance => "performance.json",
        };
        let on: Vec<Part> = Part::ALL.into_iter().filter(|p| names(&files).iter().any(|n| n.starts_with(of(*p)))).collect();
        let meant: Vec<Part> = Part::ALL.into_iter().filter(|p| if part == Part::Performance { true } else { *p != part && *p != Part::Performance }).collect();
        assert_eq!(on, meant, "{part:?} pressed");
        assert_eq!(text_of(&files, "support.json").contains(&format!("\"{}\"", part.title())), part == Part::Performance);
        if part == Part::Performance {
            assert!(text_of(&files, "performance.json").contains(MARKER));
            assert!(!files.iter().any(|f| f.1.contains("Another")));
        }
    }
}

// Each file is read on the screen as it will be written, before anything is; a long one a stretch at a time.
#[test]
fn every_file_is_read_before_it_is_saved() {
    let mut r = rig("diag-review");
    let long: String = (0..1200).map(|i| format!("+{i}.000 I shell[1]: line {i}\n")).collect();
    put(r.config.join("log/shell.log"), long);
    open(&mut r);
    r.press_row("Create support file");
    assert!(rows(r.ui()).iter().any(|x| x.cursor && x.label.starts_with("System")), "the cursor starts at the first part");
    r.press_row("Review and save");
    assert_eq!(labels(r.ui())[..3], ["Save", "system.json", "logs/now/engine.log"]);
    r.press_row("logs/now/worker-org.example.slow.log");
    assert_eq!(r.c.path().last().unwrap(), "logs/now/worker-org.example.slow.log");
    assert_eq!(labels(r.ui()), ["+1.000 I worker-org.example.slow[9]:  [2J\u{fffd}\u{fffd} hello"], "a control character is not shown as one");
    back(&mut r);
    assert!(rows(r.ui()).iter().any(|x| x.cursor && x.label == "logs/now/worker-org.example.slow.log"), "back on its row");
    r.press_row("logs/now/shell.log");
    let end = |r: &mut Rig| {
        r.act(Action::End(1));
        rows(r.ui()).last().unwrap().label.to_string()
    };
    assert_eq!(end(&mut r), "Later lines");
    r.act(Action::Confirm(None));
    assert_eq!(rows(r.ui())[0].label, "Earlier lines");
    assert_eq!(rows(r.ui())[1].label, "+500.000 I shell[1]: line 500");
    assert_eq!(end(&mut r), "Later lines");
    r.act(Action::Confirm(None));
    assert_eq!(end(&mut r), "+1199.000 I shell[1]: line 1199");
    r.act(Action::End(-1));
    r.act(Action::Confirm(None));
    assert_eq!(rows(r.ui())[1].label, "+500.000 I shell[1]: line 500", "and back");
    // Out of the page, a level at a time.
    for _ in 0..3 {
        back(&mut r);
    }
    assert_eq!(r.c.path(), ["Settings", "Diagnostics"]);
}

// A file already there is replaced only when the question says so.
#[test]
fn a_file_there_is_asked_about() {
    let mut r = rig("diag-replace");
    let to = r.config.join("out");
    put(saved(&to), "mine");
    open(&mut r);
    r.press_row("Create support file");
    assert_eq!(save(&mut r, &to), b"mine");
    r.answer_notice("Cancel");
    assert_eq!(std::fs::read(saved(&to)).unwrap(), b"mine");
    r.press_row("Save here");
    r.answer_notice("Replace");
    assert!(std::fs::read(saved(&to)).unwrap().starts_with(b"PK"));
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 1, "nothing else is left there");
}

// A name typed is a name in the folder shown, whatever is in it; a drive that refuses is said.
#[test]
fn a_name_is_not_a_path_and_a_refusal_is_said() {
    let mut r = rig("diag-name");
    let to = r.config.join("out/in");
    std::fs::create_dir_all(&to).unwrap();
    r.c.set_files_dir(to.clone());
    open(&mut r);
    r.press_row("Create support file");
    r.press_row("Review and save");
    r.press_row("Save");
    assert!(matches!(r.press_row("Name"), Outcome::Prompt(..)));
    r.type_text("../mine");
    r.press_row("Save here");
    assert!(to.join("..-mine.zip").is_file() && !to.join("../mine.zip").exists());
    assert_eq!(support::write(&to.join("..-mine.zip"), b"x", false).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    r.press_row("Create support file");
    r.press_row("Review and save");
    r.press_row("Save");
    std::fs::remove_dir_all(&to).unwrap();
    r.press_row("Save here");
    assert!(r.danger_lines().join(" ").starts_with("Not saved: "), "{:?}", r.danger_lines());
}

// An engine that has ended: the logs, which say why, are there all the same.
#[test]
fn without_an_engine_the_logs_are_still_saved() {
    let mut r = rig("diag-gone");
    r.e.fail = ["session.status", "packages.installed", "graph.get", "performance.info", "packages.preinstalled", "record.storage"].map(|m| (m.into(), "gone".into())).to_vec();
    let to = r.config.join("out");
    std::fs::create_dir_all(&to).unwrap();
    open(&mut r);
    assert!(value_of(r.ui(), "Versions").ends_with("engine Unknown"));
    r.press_row("Create support file");
    let files = unzip(&save(&mut r, &to));
    assert!(names(&files).contains(&"logs/now/engine.log") && !names(&files).contains(&"packages.json"), "{:?}", names(&files));
}

// Whichever Performance is open, its document and no other; one that is not in the library is not there.
#[test]
fn the_document_is_the_open_performances() {
    let r = rig("diag-document");
    let of = |id: &str| {
        let s = support::Sources { rings: r.config.join("log"), data: Some(r.config.join("data")), performance: json!({"id": id}), ..Default::default() };
        support::collect(&s).into_iter().find(|f| f.part == Part::Performance).map(|f| f.text)
    };
    assert!(of("perf-1").unwrap().contains(MARKER));
    assert!(of("perf-2").unwrap().contains("Another"));
    assert_eq!((of("perf-3"), of("")), (None, None));
}

// An engine that hangs answers nothing: after a while the file is put together without it.
#[test]
fn an_engine_that_does_not_answer_is_not_waited_for() {
    let mut r = rig("diag-hung");
    open(&mut r);
    r.c.take_later();
    // The press, its requests left unanswered.
    r.c.act(Action::Move { pane: None, by: 1 });
    r.c.act(Action::End(1));
    r.c.act(Action::Confirm(None));
    r.c.out.clear();
    assert_eq!(value_of(r.ui(), "Logs"), "Reading...");
    let later = r.c.take_later();
    assert_eq!(later.len(), 1);
    for (_, done) in later {
        r.c.worked(done);
    }
    r.settle();
    assert!(labels(r.ui()).iter().any(|l| l.starts_with("Logs (")), "{:?}", labels(r.ui()));
}

// A link where a log should be is not followed: what it points at is not Oscairn's to give away.
#[cfg(unix)]
#[test]
fn a_link_among_the_logs_is_not_followed() {
    let r = rig("diag-link");
    let (log, data) = (r.config.join("log"), r.config.join("data"));
    std::os::unix::fs::symlink(data.join("Keys/mine.key"), log.join("sly.log")).unwrap();
    std::os::unix::fs::symlink(data.join("Keys/mine.key"), data.join("Logs/boots/0123456789ab/sly.log")).unwrap();
    std::fs::remove_file(data.join("Logs/system.log")).unwrap();
    std::os::unix::fs::symlink(data.join("Keys/mine.key"), data.join("Logs/system.log")).unwrap();
    let files = support::collect(&support::Sources { rings: log, data: Some(data), ..Default::default() });
    assert!(files.iter().any(|f| f.part == Part::Logs));
    assert!(!files.iter().any(|f| f.text.contains(KEY)));
}

/// The page's rows on the shell, once `there` holds: its work is on a thread, looked for by a timer.
fn on_the_shell(s: &mut super::settings_shell::Shelf, there: impl Fn(&[String]) -> bool) -> Vec<String> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        s.serve();
        s.f.drain();
        let now = labels(&s.ui());
        if there(&now) || std::time::Instant::now() > until {
            return now;
        }
    }
}

// Through the shell: the requests sent, the reading off the UI thread and its answer. And with the engine gone, when the
// file is wanted most, it is put together all the same, at once.
#[test]
fn the_shell_puts_the_file_together_with_an_engine_and_without() {
    for gone in [false, true] {
        let mut s = super::settings_shell::Shelf::new(if gone { "diag-shell-gone" } else { "diag-shell" });
        put(s.config.join("log/engine.log"), "+1.000 I engine[1]: hello\n");
        let ui = s.ui();
        ui.global::<crate::HomeState>().invoke_tapped(tile_of(&ui, "Settings"));
        s.serve();
        let at = ui.global::<crate::SettingsState>().get_pages().iter().position(|p| p == "Diagnostics").unwrap();
        ui.global::<crate::SettingsState>().invoke_show_page(at as i32);
        s.serve();
        if gone {
            s.f.engine.writer.shutdown(std::net::Shutdown::Both).unwrap();
            s.f.pump(); // lost
        }
        for _ in 0..6 {
            assert!(ui.invoke_key(slint::SharedString::from(slint::platform::Key::DownArrow))); // the first shows the cursor
        }
        assert!(ui.invoke_key(slint::SharedString::from(slint::platform::Key::Return)));
        let began = std::time::Instant::now();
        let rows = on_the_shell(&mut s, |r| r.iter().any(|l| l.starts_with("Logs (")));
        assert!(rows.iter().any(|l| l.starts_with("Logs (")), "gone {gone}: {rows:?}");
        assert!(began.elapsed() < std::time::Duration::from_secs(4), "not after the wait for a hung engine: {:?}", began.elapsed());
        assert_eq!(rows.iter().any(|l| l.starts_with("Installed packages (")), !gone);
    }
}
