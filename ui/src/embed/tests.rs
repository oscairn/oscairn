// SPDX-License-Identifier: AGPL-3.0-or-later
//! The editor without a window (embed.rs): what a DAW does with it, against an engine that answers nothing much. Its views
//! are tested in a host's window by hosts/plugin-clap/rust/tests/clap_gui.rs, and Windows' below.

use super::*;
use crate::client::tests::FakeEngine;
use serde_json::json;
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::sync::atomic::AtomicU32;
#[cfg(windows)]
use uds_windows::UnixListener;

const LONG: Duration = Duration::from_secs(60);

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + LONG;
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// An editor of an engine that answers each request with an empty result, until `gone`, when the editor ends its connection.
struct Rig {
    editor: Editor,
    fronts: Arc<Mutex<Vec<String>>>,
    gone: std::thread::JoinHandle<()>,
}
impl Rig {
    fn new(picked: bool) -> Rig {
        crate::tests::own_folders();
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!("oscairn-ui-embed-{}-{}.sock", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let editor = Editor::new(path, picked).unwrap();
        let fronts = Arc::new(Mutex::new(vec![]));
        let seen = fronts.clone();
        let gone = std::thread::spawn(move || {
            let mut engine = FakeEngine::new(listener.accept().unwrap().0);
            engine.writer.set_nonblocking(true).unwrap();
            loop {
                if let Some(r) = engine.try_request(Duration::from_millis(5)) {
                    let answer = json!({"jsonrpc": "2.0", "id": r["id"], "result": {}}).to_string() + "\n";
                    let _ = std::io::Write::write_all(&mut engine.writer, answer.as_bytes()); // refused by an editor just closed
                }
                seen.lock().unwrap().append(&mut engine.fronts);
                // Whether the other end is still there, without a request.
                engine.writer.set_nonblocking(true).unwrap();
                let ended = !matches!(std::io::Write::write(&mut engine.writer, b"\n"), Err(e) if e.kind() == ErrorKind::WouldBlock) && {
                    std::thread::sleep(Duration::from_millis(1));
                    std::io::Write::write(&mut engine.writer, b"\n").is_err_and(|e| e.kind() != ErrorKind::WouldBlock)
                };
                engine.writer.set_nonblocking(false).unwrap();
                if ended {
                    return;
                }
            }
        });
        Rig { editor, fronts, gone }
    }
    fn picture(&self) -> (u32, u32, Vec<Pixel>) {
        let frame = self.editor.shared.frame();
        (frame.width, frame.height, frame.pixels.clone())
    }
    fn shows(&self, width: u32, height: u32) {
        until(&format!("a frame of {width} by {height}"), || self.picture().0 == width && self.picture().1 == height);
        let pixels = self.picture().2;
        assert!(pixels.len() == (width * height) as usize && pixels.iter().any(|p| *p != pixels[0]), "it shows something");
    }
    fn front(&self, app: &str) {
        until(&format!("{app} in front"), || self.fronts.lock().unwrap().last().is_some_and(|f| f == app));
    }
    fn key(&self, k: Key, stroke: Stroke) -> bool {
        key(&self.editor.shared, &self.editor.ui, char::from(k).into(), stroke)
    }
    /// The editor closed; its connection and its thread are then over.
    fn close(self) {
        let ui = self.editor.ui.clone();
        drop(self.editor);
        assert!(ui.send(Box::new(|_| {})).is_err(), "its thread ended before the drop returned");
        until("its connection is closed", || self.gone.is_finished());
        self.gone.join().unwrap();
    }
}

/// Shown, hidden, sized and scaled as a DAW does before it gives a window.
#[test]
fn it_draws_at_the_daws_size_while_shown() {
    let mut r = Rig::new(false);
    let (w, h) = r.editor.size();
    assert!(h > 0 && w > h);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.picture().0, 0, "nothing is drawn before it is shown");
    r.editor.show(true);
    r.shows(w, h);
    assert!(r.editor.resize(1000, 700));
    r.shows(1000, 700);
    assert_eq!(r.editor.size(), (1000, 700));
    assert!(!r.editor.resize(0, 700) && !r.editor.resize(1000, MOST + 1), "no size at all, and one too large");
    assert_eq!(r.editor.size(), (1000, 700));
    let (least_w, least_h) = r.editor.fitting((1, 1));
    assert!(least_w >= 900 && least_h >= 620, "the least every screen fits");
    assert_eq!(r.editor.fitting((u32::MAX, u32::MAX)), (MOST, MOST));
    assert!(!r.editor.set_scale(f64::NAN) && !r.editor.set_scale(0.) && !r.editor.set_scale(100.));
    if LOGICAL_SIZES {
        assert!(!r.editor.set_scale(2.), "the system scales");
    } else {
        let (w, h) = r.editor.size();
        let before = r.editor.scale;
        assert!(r.editor.set_scale(before * 2.));
        assert_eq!(r.editor.size(), (w * 2, h * 2), "as much shown, twice the pixels");
        r.shows(w * 2, h * 2);
        assert!(r.editor.set_scale(before));
        r.shows(w, h);
    }
    r.editor.show(false);
    std::thread::sleep(Duration::from_millis(100));
    r.editor.resize(1100, 800);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.picture().0, 1000, "nothing is drawn while hidden");
    r.editor.show(true);
    r.shows(1100, 800);
    r.close();
}

/// Keys and the pointer reach the screens, and the DAW keeps its own keys.
#[test]
fn events_reach_the_screens() {
    let mut r = Rig::new(false);
    r.editor.show(true);
    r.front("oscairn.library");
    let (w, h) = r.editor.size();
    r.shows(w, h);
    for own in [" ", "a", "1", ""] {
        assert!(!key(&r.editor.shared, &r.editor.ui, own.into(), Stroke::Down), "{own:?} is the DAW's");
    }
    let library = r.picture().2;
    assert!(r.key(Key::Escape, Stroke::Down) && r.key(Key::Escape, Stroke::Up));
    until("Escape shows Home", || r.picture().2 != library);
    // The first tile, by Home's keys, then by a click.
    assert!(r.key(Key::Home, Stroke::Down) && r.key(Key::Home, Stroke::Up));
    assert!(r.key(Key::Return, Stroke::Down) && r.key(Key::Return, Stroke::Up));
    r.front("oscairn.performance");
    r.key(Key::Escape, Stroke::Down);
    r.key(Key::Escape, Stroke::Up);
    let click = |x: f64, y: f64| {
        for what in [Pointer::Move, Pointer::Down(PointerEventButton::Left), Pointer::Up(PointerEventButton::Left)] {
            pointer(&r.editor.ui, what, x * r.editor.scale, y * r.editor.scale);
        }
    };
    click(1000., 120.); // the last tile
    r.front("oscairn.settings");
    r.key(Key::Escape, Stroke::Down);
    r.key(Key::Escape, Stroke::Up);
    click(600., 120.);
    r.front("oscairn.library");
    // Text is typed: every key is the UI's, until that ends.
    click(640., 76.); // the search field
    until("the search field is typed in", || r.editor.shared.typing.load(Relaxed));
    let empty = r.picture().2;
    for own in [" ", "a"] {
        assert!(key(&r.editor.shared, &r.editor.ui, own.into(), Stroke::Down) && key(&r.editor.shared, &r.editor.ui, own.into(), Stroke::Up));
    }
    until("what is typed shows", || r.picture().2 != empty);
    r.key(Key::Escape, Stroke::Down);
    r.key(Key::Escape, Stroke::Up);
    until("the DAW has its keys again", || !r.editor.shared.typing.load(Relaxed));
    r.close();
}

/// The first screen shows before the engine is found: what it lists is asked for once it is.
#[test]
fn the_library_is_asked_for_though_the_engine_comes_late() {
    crate::tests::own_folders();
    let path = std::env::temp_dir().join(format!("oscairn-ui-embed-late-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let _editor = Editor::new(path.clone(), false).unwrap();
    std::thread::sleep(Duration::from_millis(500)); // it is on the Library by now, and found no engine
    let listener = UnixListener::bind(&path).unwrap();
    let mut engine = FakeEngine::new(listener.accept().unwrap().0);
    loop {
        let r = engine.try_request(Duration::from_secs(5)).expect("the Library's own requests come");
        if r["method"] == "library.libraries" {
            break;
        }
        engine.send(&(json!({"jsonrpc": "2.0", "id": r["id"], "result": {}}).to_string() + "\n"));
    }
}

/// Every instance of the plugin has its own, and closing one leaves the other.
#[test]
fn two_are_apart() {
    let (mut a, mut b) = (Rig::new(false), Rig::new(true));
    a.editor.show(true);
    b.editor.show(true);
    a.front("oscairn.library");
    b.front("oscairn.performance");
    a.close();
    let (w, h) = (1200, 640);
    b.editor.resize(w, h);
    b.shows(w, h);
    b.close();
}

/// Opened and closed again and again, at every moment of its start.
#[test]
fn it_closes_at_any_moment() {
    for wait in [0, 0, 1, 5, 20, 100, 400] {
        let mut r = Rig::new(wait % 2 == 0);
        r.editor.show(true);
        std::thread::sleep(Duration::from_millis(wait));
        let began = Instant::now();
        drop(r.editor);
        assert!(began.elapsed() < LONG / 2);
    }
    crate::tests::own_folders();
    // With no engine at all: it waits to connect again.
    let mut alone = Editor::new(std::env::temp_dir().join("oscairn-ui-embed-none.sock"), false).unwrap();
    alone.show(true);
    std::thread::sleep(Duration::from_millis(300));
    let began = Instant::now();
    drop(alone);
    assert!(began.elapsed() < Duration::from_secs(5), "it ends without one");
}

/// What another thread hands to the UI (a plugin scan's answer) runs on the editor's thread.
#[test]
fn a_threads_answer_comes_to_its_editor() {
    let r = Rig::new(false);
    let (told, answer) = channel();
    r.editor.ui.send(Box::new(move |_| {
        let post = shell::poster();
        let here = std::thread::current().id();
        std::thread::spawn(move || post(Box::new(move || _ = told.send(std::thread::current().id() == here))));
    }))
    .unwrap();
    assert!(answer.recv_timeout(LONG).unwrap());
    r.close();
}

/// Only what changed is copied to the view, cut to the picture.
#[test]
fn changed_rows() {
    let mut f = Frame { pixels: (0..12).map(Pixel).collect(), width: 4, height: 3, changed: None };
    f.change((1, 1, 1, 1));
    f.change((2, 2, 1, 1));
    assert_eq!(f.changed, Some((1, 1, 2, 2)), "both and what is between");
    let (area, rows) = f.rows((2, 1, 9, 9));
    assert_eq!((area, rows.map(<[Pixel]>::to_vec).collect::<Vec<_>>()), ((2, 1, 2, 2), vec![vec![Pixel(6), Pixel(7)], vec![Pixel(10), Pixel(11)]]));
    assert_eq!(f.rows((9, 9, 1, 1)).1.flatten().count(), 0);
    let mut p = Pixel::from_rgb(200, 100, 0);
    assert_eq!(p, Pixel(0x00c86400));
    p.blend(PremultipliedRgbaColor { red: 128, green: 0, blue: 0, alpha: 128 });
    assert_eq!(p, Pixel(0x00e33100), "half red over it");
}

/// A child of a DAW's window: painted, clicked, and gone with either.
#[cfg(windows)]
#[test]
fn in_a_windows_window() {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: windows of this thread, its messages run here.
    unsafe {
        let parent = || CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPEDWINDOW, 0, 0, 1300, 800, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
        let run = || {
            let mut m = std::mem::zeroed();
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        };
        for theirs_first in [false, true] {
            let mut r = Rig::new(false);
            assert!(r.editor.resize(900, 620)); // all of it on a small screen (CI's): GetPixel reads nothing beyond
            let window = parent();
            ShowWindow(window, SW_SHOWNA);
            assert!(r.editor.attach(std::ptr::null_mut()).is_err());
            r.editor.attach(window).unwrap();
            assert!(r.editor.attach(window).is_err(), "one window");
            r.editor.show(true);
            let child = GetWindow(window, GW_CHILD);
            assert!(!child.is_null() && IsWindowVisible(child) != 0);
            r.front("oscairn.library");
            until(&format!("the system's window shows the frame, on a screen of {} by {}", GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)), || {
                run();
                let (w, h, pixels) = r.picture();
                let dc = GetDC(child);
                let same = w > 0 && (0..20).all(|i| {
                    let (x, y) = (w / 21 * (i + 1), h / 21 * (i + 1));
                    let c = GetPixel(dc, x as i32, y as i32); // 0x00BBGGRR
                    (c & 0xff) << 16 | c & 0xff00 | c >> 16 & 0xff == pixels[(y * w + x) as usize].0
                });
                ReleaseDC(child, dc);
                same
            });
            let library = r.picture().2;
            SendMessageW(child, WM_KEYDOWN, 0x1b, 1); // Escape
            SendMessageW(child, WM_KEYUP, 0x1b, 1);
            until("Escape shows Home", || r.picture().2 != library);
            r.editor.resize(1000, 700);
            r.shows(1000, 700);
            r.editor.show(false);
            assert_eq!(IsWindowVisible(child), 0);
            if theirs_first {
                DestroyWindow(window);
            }
            r.close();
            assert_eq!(IsWindow(child), 0);
            DestroyWindow(window);
        }
    }
}
