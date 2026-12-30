// SPDX-License-Identifier: MIT
//! A UI module as a plugin's editor (`gui::Module`, RFC 0048 step 9): its life through clap.gui (shown, hidden, shown
//! again, closed by itself and started again, ended with the editor), its edits reaching the host as the plugin's own
//! gestures and values, the values the host changes reaching it, and a hostile module's lines passed over.
//!
//! The module is this program run again with `--stdio` (the test has its own main), playing the script named in
//! FAKE_SCRIPT and writing every line it reads to the file FAKE_LOG.
// Every unsafe call here: the table the CLAP header gives for clap.gui, on a live plugin, with values of our own that
// live through the call.
#![allow(clippy::undocumented_unsafe_blocks)]
use oscairn_plugin::clap_sys::ext::gui::*;
use oscairn_plugin::gui::{Controls, Editor, Gui, Module};
use oscairn_plugin::testing::{Harness, Send as In, Sent};
use oscairn_plugin::*;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PARAMS: &[Param] = &[Param::new(1, "Gain", -60.0, 12.0, 0.0).unit("dB"), Param::new(2, "Mode", 0.0, 3.0, 0.0).stepped()];

/// The program the next editor runs (a missing one, for the test of a module that cannot start).
static PROGRAM: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The last editor's controls.
static CONTROLS: Mutex<Option<Controls>> = Mutex::new(None);

struct Side;
impl MainThread for Side {
    fn editor(&self, _floating: bool, controls: Controls) -> Option<Box<dyn Editor>> {
        *CONTROLS.lock().unwrap() = Some(controls.clone());
        Some(Box::new(Module::new(PROGRAM.lock().unwrap().clone()?, controls)))
    }
}

struct Moduled;
impl Plugin for Moduled {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.module", name: c"test.module", ..Descriptor::DEFAULT };
    const PARAMS: &'static [Param] = PARAMS;
    const GUI: Gui = Gui { embedded: false, floating: true };
    fn new(_: Host) -> Self {
        Moduled
    }
    fn main_thread(&self) -> Option<Arc<dyn MainThread>> {
        Some(Arc::new(Side))
    }
    fn render(&mut self, _: &mut Block) {}
}
oscairn_plugin::entry!(Moduled);

/// The fake module: says its script's lines, writes each line it reads to FAKE_LOG, and ends at its input's end.
fn fake() {
    let log = std::env::var("FAKE_LOG").unwrap();
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
    writeln!(log, "started").unwrap();
    let mut out = std::io::stdout();
    let script = std::env::var("FAKE_SCRIPT").unwrap();
    let say = |out: &mut std::io::Stdout, line: &[u8]| {
        out.write_all(line).unwrap();
        out.write_all(b"\n").unwrap();
        out.flush().unwrap();
    };
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().split(b'\n');
    let mut until = |log: &mut std::fs::File, word: &str| {
        for line in lines.by_ref() {
            let line = String::from_utf8(line.unwrap()).unwrap();
            writeln!(log, "{line}").unwrap();
            if line.starts_with(word) {
                return;
            }
        }
    };
    say(&mut out, b"list");
    until(&mut log, "end");
    match script.as_str() {
        "edit" => {
            eprintln!("hello from the module");
            for line in ["get 1 2", "text 1 -6", "gesture 1 1", "set 1 -6", "gesture 1 0", "set 2 2.7"] {
                say(&mut out, line.as_bytes());
            }
            until(&mut log, "never");
            writeln!(log, "eof").unwrap(); // its input closed: it was not killed
        }
        "exit" => {}
        "garbage" => {
            let long = vec![b'x'; 5000];
            let lines: [&[u8]; 14] = [
                b"",
                b"\xff\xfe set 1 3",
                b"set 99 1",
                b"set 1 NaN",
                b"set 1 inf",
                b"set 1",
                b"set 1 -1e309",
                b"gesture 1 7",
                b"gesture 99 1",
                b"get 4294967296 -1 x 99",
                b"text 1 nan",
                b"text 99 1",
                b"value 1 5",
                &long,
            ];
            for line in lines {
                say(&mut out, line);
            }
            say(&mut out, b"set 1 -6"); // after the long line: never read
            until(&mut log, "never");
        }
        other => panic!("no script {other}"),
    }
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn log_of(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_owned).collect()
}

struct Run {
    h: Harness,
    gui: clap_plugin_gui,
    log: PathBuf,
}

impl Run {
    fn new(script: &str, log: &Path) -> Run {
        std::env::set_var("FAKE_SCRIPT", script);
        std::env::set_var("FAKE_LOG", log);
        let _ = std::fs::remove_file(log);
        let h = Harness::new(&clap_entry, c"test.module", 48000.0, 64).unwrap();
        let gui = *unsafe { h.extension::<clap_plugin_gui>(CLAP_EXT_GUI.to_bytes_with_nul()) }.expect("clap.gui");
        assert!(unsafe { gui.create.unwrap()(h.plugin(), null(), true) }, "a floating editor is made");
        Run { h, gui, log: log.to_owned() }
    }
    fn show(&self, visible: bool) -> bool {
        let f = if visible { self.gui.show } else { self.gui.hide };
        unsafe { f.unwrap()(self.h.plugin()) }
    }
    fn suggest_title(&self, title: &std::ffi::CStr) {
        unsafe { self.gui.suggest_title.unwrap()(self.h.plugin(), title.as_ptr()) };
    }
    fn starts(&self) -> usize {
        log_of(&self.log).iter().filter(|l| *l == "started").count()
    }
    /// Blocks until `want` were sent out, gathering everything the plugin sent.
    fn sent_until(&mut self, want: &[Sent]) -> Vec<Sent> {
        let mut all = Vec::new();
        wait("the edits", || {
            self.h.process(&mut [], &mut [vec![0.0; 64], vec![0.0; 64]], &[]);
            all.extend_from_slice(self.h.sent());
            want.iter().all(|w| all.contains(w))
        });
        all
    }
    fn destroy(&self) {
        unsafe { self.gui.destroy.unwrap()(self.h.plugin()) };
    }
}

fn param(id: u32, value: f64) -> Sent {
    Sent::Event { time: 0, event: Event::Param { id, value, note: Note::ANY } }
}

/// The module reads the table, edits with a gesture (the host hears begin, value, end, in that order), a stepped value
/// is rounded, the host's automation reaches it, and hide, show and the editor's end end and start its process.
fn edits_and_life(folder: &Path) {
    let mut run = Run::new("edit", &folder.join("edit.log"));
    run.suggest_title(c"Moduled — Track 1");
    assert!(run.show(true));
    assert!(run.show(true), "shown twice: one module");
    let gesture = |begin| Sent::Gesture { time: 0, id: 1, begin };
    let all = run.sent_until(&[gesture(true), param(1, -6.0), gesture(false), param(2, 3.0)]);
    let at = |s: Sent| all.iter().position(|x| *x == s).unwrap();
    assert!(at(gesture(true)) < at(param(1, -6.0)) && at(param(1, -6.0)) < at(gesture(false)), "{all:?}");
    assert_eq!(all.iter().filter(|s| matches!(s, Sent::Gesture { .. })).count(), 2, "each told once: {all:?}");
    for _ in 0..4 {
        run.h.process(&mut [], &mut [vec![0.0; 64], vec![0.0; 64]], &[]);
        assert_eq!(run.h.sent(), [], "each edit told once");
    }
    assert!(CONTROLS.lock().unwrap().clone().unwrap().edit(2, 1.0));
    run.h.process(&mut [], &mut [vec![0.0; 64], vec![0.0; 64]], &[]);
    assert_eq!(run.h.sent(), [param(2, 1.0)], "the next edit alone");
    wait("the answers", || log_of(&run.log).iter().any(|l| l == "value 2 3"));
    let log = log_of(&run.log);
    assert!(log.iter().any(|l| l == "title Moduled — Track 1"), "initial suggested title in {log:?}");
    for line in ["param 1 -60 12 0 Gain", "param 2 0 3 1 Mode", "end", "value 1 0", "value 2 0", "text 1 -6.00 dB", "value 1 -6"] {
        assert!(log.iter().any(|l| l == line), "{line} in {log:?}");
    }
    assert_eq!(log.iter().filter(|l| *l == "value 1 -6").count(), 1, "set must not echo a duplicate value: {log:?}");
    // Live title update while shown.
    run.suggest_title(c"Moduled — Lead\nLine2");
    wait("the updated title", || log_of(&run.log).iter().any(|l| l == "title Moduled — Lead Line2"));
    // The host automates: the module hears it.
    run.h.process(&mut [], &mut [vec![0.0; 64], vec![0.0; 64]], &[In::Param { time: 0, id: 1, value: 6.5 }]);
    wait("the host's value", || log_of(&run.log).iter().any(|l| l == "value 1 6.5"));
    assert_eq!(run.starts(), 1);
    assert!(run.show(false));
    assert!(run.show(true));
    wait("a second start", || run.starts() == 2);
    wait("title re-sent on restart", || log_of(&run.log).iter().filter(|l| *l == "title Moduled — Lead Line2").count() == 2);
    run.destroy();
    run.destroy(); // twice: nothing left to end
    std::thread::sleep(Duration::from_millis(300));
    assert!(!log_of(&run.log).iter().any(|l| l == "eof"), "hidden and destroyed, the module is killed, not left to read on");
    assert_eq!(run.h.gui_closed(), 0, "ended by the host: not closed by the person");
}

/// A module that exits by itself: the host hears its window closed, and a show starts it again.
fn closed_by_itself(folder: &Path) {
    let mut run = Run::new("exit", &folder.join("exit.log"));
    assert!(run.show(true));
    wait("the host told", || {
        run.h.main_thread();
        run.h.gui_closed() == 1
    });
    assert!(run.show(true));
    wait("a second start", || run.starts() == 2);
    run.destroy();
}

/// A hostile module's lines change nothing and answer nothing; a line too long ends it, as if its window closed.
fn hostile(folder: &Path) {
    let mut run = Run::new("garbage", &folder.join("garbage.log"));
    assert!(run.show(true));
    wait("the host told", || {
        run.h.process(&mut [], &mut [vec![0.0; 64], vec![0.0; 64]], &[]);
        assert_eq!(run.h.sent(), [], "nothing edited");
        run.h.main_thread();
        run.h.gui_closed() == 1
    });
    let c = CONTROLS.lock().unwrap().clone().unwrap();
    assert_eq!((c.params().get(1), c.params().get(2)), (0.0, 0.0));
    let log = log_of(&run.log);
    assert!(!log.iter().any(|l| l.starts_with("text") || l.starts_with("value 99")), "{log:?}");
    run.destroy();
}

/// Controls refuse what the table lacks; a module that cannot start makes show fail.
fn refusals(folder: &Path) {
    *PROGRAM.lock().unwrap() = Some(folder.join("no-such-module"));
    let run = Run::new("edit", &folder.join("none.log"));
    let c = CONTROLS.lock().unwrap().clone().unwrap();
    assert!(!c.edit(99, 1.0) && !c.edit(1, f64::NAN) && !c.edit(1, f64::INFINITY) && !c.gesture(99, true));
    assert!(c.edit(1, 100.0) && c.params().get(1) == 12.0, "kept within the range");
    assert!(!run.show(true), "a module that is not there");
    run.destroy();
}

fn main() {
    if std::env::args().any(|a| a == "--stdio") {
        return fake();
    }
    // The SDK offers a floating editor on Linux only with a display to show it on; the fake module opens none.
    if cfg!(all(unix, not(target_os = "macos"))) && std::env::var_os("DISPLAY").is_none() {
        std::env::set_var("DISPLAY", ":0");
    }
    let folder = std::env::temp_dir().join(format!("oscairn-module-test-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    *PROGRAM.lock().unwrap() = Some(std::env::current_exe().unwrap());
    edits_and_life(&folder);
    closed_by_itself(&folder);
    hostile(&folder);
    refusals(&folder);
    let _ = std::fs::remove_dir_all(&folder);
    println!("module: 4 passed");
}
