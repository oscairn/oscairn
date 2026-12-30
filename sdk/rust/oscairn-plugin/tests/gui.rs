// SPDX-License-Identifier: MIT
//! clap.gui through the table a host reads (RFC 0048 step 9): the APIs offered, an embedded editor's whole life, the
//! floating one, and a hostile host's calls (null pointers, zero and huge sizes, other systems' windows, calls out of
//! order and repeated), with every editor made dropped again.
// Every unsafe call here: the table the CLAP header gives for clap.gui, on a live plugin, with values of our own that
// live through the call.
#![allow(clippy::undocumented_unsafe_blocks)]
use oscairn_plugin::clap_sys::ext::gui::*;
use oscairn_plugin::clap_sys::plugin::clap_plugin;
use oscairn_plugin::gui::{Controls, Editor, Gui, Hints, Parent, MAX_SIDE};
use oscairn_plugin::testing::{Harness, Sent};
use oscairn_plugin::*;
use std::ffi::{c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

static MADE: AtomicU32 = AtomicU32::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);
/// The next editor call panics.
static PANIC: AtomicBool = AtomicBool::new(false);

/// What the editors were asked, in order.
static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The last editor's controls, for gesture tests.
static LAST_CONTROLS: Mutex<Option<Controls>> = Mutex::new(None);
fn log(call: String) {
    if PANIC.swap(false, SeqCst) {
        panic!("an editor's bug");
    }
    CALLS.lock().unwrap().push(call);
}
fn calls() -> Vec<String> {
    std::mem::take(&mut *CALLS.lock().unwrap())
}

struct Recorder {
    size: (u32, u32),
    floating: bool,
}
impl Editor for Recorder {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn hints(&self) -> Option<Hints> {
        Some(Hints { horizontal: true, vertical: true, aspect: Some((4, 3)), min: (400, 300), max: (1600, 1200) })
    }
    fn set_size(&mut self, width: u32, height: u32) -> bool {
        log(format!("size {width}x{height}"));
        self.size = (width, height);
        true
    }
    fn set_scale(&mut self, scale: f64) -> bool {
        log(format!("scale {scale}"));
        true
    }
    fn attach(&mut self, parent: Parent) -> Result<(), String> {
        log(format!("attach {parent:?}"));
        Ok(())
    }
    fn show(&mut self, visible: bool) -> bool {
        log(format!("show {visible}"));
        true
    }
    fn set_title(&mut self, title: &str) {
        log(format!("title {} {}", title.chars().count(), self.floating));
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        DROPPED.fetch_add(1, SeqCst);
    }
}

struct Side;
impl MainThread for Side {
    fn editor(&self, floating: bool, controls: Controls) -> Option<Box<dyn Editor>> {
        MADE.fetch_add(1, SeqCst);
        *LAST_CONTROLS.lock().unwrap() = Some(controls);
        // A floating editor reports a size out of bounds, as a buggy one might.
        Some(Box::new(Recorder { size: if floating { (0, u32::MAX) } else { (800, 600) }, floating }))
    }
}

macro_rules! plugin {
    ($name:ident, $id:literal, $gui:expr) => {
        struct $name;
        impl Plugin for $name {
            const DESCRIPTOR: Descriptor = Descriptor { id: $id, name: $id, ..Descriptor::DEFAULT };
            const PARAMS: &'static [Param] = &[Param::new(1, "Gain", 0.0, 1.0, 0.5)];
            const GUI: Gui = $gui;
            fn new(_: Host) -> Self {
                $name
            }
            fn main_thread(&self) -> Option<Arc<dyn MainThread>> {
                Some(Arc::new(Side))
            }
            fn render(&mut self, _: &mut Block) {}
        }
    };
}
plugin!(Both, c"test.both", Gui::ANY);
plugin!(Embedded, c"test.embedded", Gui { embedded: true, floating: false });
plugin!(Floating, c"test.floating", Gui { embedded: false, floating: true });
plugin!(Without, c"test.without", Gui::NONE);

oscairn_plugin::entry!(Both, Embedded, Floating, Without);

fn gui(h: &Harness) -> clap_plugin_gui {
    *unsafe { h.extension::<clap_plugin_gui>(CLAP_EXT_GUI.to_bytes_with_nul()) }.expect("clap.gui")
}

const NATIVE: &CStr = if cfg!(target_os = "macos") {
    CLAP_WINDOW_API_COCOA
} else if cfg!(target_os = "windows") {
    CLAP_WINDOW_API_WIN32
} else {
    CLAP_WINDOW_API_X11
};
const OTHERS: [&CStr; 4] = [CLAP_WINDOW_API_COCOA, CLAP_WINDOW_API_WIN32, CLAP_WINDOW_API_X11, CLAP_WINDOW_API_WAYLAND];

fn window(api: &CStr, handle: usize) -> clap_window {
    clap_window { api: api.as_ptr(), specific: clap_window_handle { ptr: handle as *mut c_void } }
}
fn size(g: &clap_plugin_gui, p: &clap_plugin) -> Option<(u32, u32)> {
    let (mut w, mut h) = (0, 0);
    unsafe { g.get_size.unwrap()(p, &mut w, &mut h) }.then_some((w, h))
}
fn adjust(g: &clap_plugin_gui, p: &clap_plugin, mut w: u32, mut h: u32) -> Option<(u32, u32)> {
    unsafe { g.adjust_size.unwrap()(p, &mut w, &mut h) }.then_some((w, h))
}
fn preferred(g: &clap_plugin_gui, p: &clap_plugin) -> Option<(&'static CStr, bool)> {
    let (mut api, mut floating) = (null(), false);
    unsafe { g.get_preferred_api.unwrap()(p, &mut api, &mut floating) }.then(|| (unsafe { CStr::from_ptr(api) }, floating))
}
fn parent_of(handle: usize) -> String {
    if cfg!(target_os = "macos") {
        format!("Cocoa(0x{handle:x})")
    } else if cfg!(target_os = "windows") {
        format!("Win32(0x{handle:x})")
    } else {
        format!("X11({handle})")
    }
}

fn embedded_life() {
    let h = Harness::new(&clap_entry, c"test.both", 48000.0, 64).unwrap();
    let (g, p) = (gui(&h), h.plugin());
    let gp = |f: Option<unsafe extern "C" fn(*const clap_plugin) -> bool>| unsafe { f.unwrap()(p) };

    assert_eq!(preferred(&g, p), Some((NATIVE, false)), "embedded first");
    assert!(unsafe { g.is_api_supported.unwrap()(p, NATIVE.as_ptr(), false) });
    for other in OTHERS.into_iter().filter(|a| *a != NATIVE) {
        assert!(!unsafe { g.is_api_supported.unwrap()(p, other.as_ptr(), false) }, "{other:?} is not this system's");
    }
    assert!(!unsafe { g.is_api_supported.unwrap()(p, null(), false) }, "embedding needs an API");
    assert!(!unsafe { g.create.unwrap()(p, c"carbon".as_ptr(), false) });

    // Before a create, every call is refused.
    assert_eq!(size(&g, p), None);
    assert!(!gp(g.show) && !gp(g.hide) && !gp(g.can_resize));
    assert!(!unsafe { g.set_parent.unwrap()(p, &window(NATIVE, 0x1000)) });
    unsafe { g.destroy.unwrap()(p) }; // a destroy without a create: nothing to do
    assert_eq!(MADE.load(SeqCst), 0);

    assert!(unsafe { g.create.unwrap()(p, NATIVE.as_ptr(), false) });
    assert!(!unsafe { g.create.unwrap()(p, NATIVE.as_ptr(), false) }, "one editor at a time");
    assert_eq!(MADE.load(SeqCst), 1);
    assert_eq!(size(&g, p), Some((800, 600)));
    assert!(gp(g.can_resize));
    let mut hints = clap_gui_resize_hints {
        can_resize_horizontally: false,
        can_resize_vertically: false,
        preserve_aspect_ratio: false,
        aspect_ratio_width: 0,
        aspect_ratio_height: 0,
    };
    assert!(unsafe { g.get_resize_hints.unwrap()(p, &mut hints) });
    assert!(hints.can_resize_horizontally && hints.can_resize_vertically && hints.preserve_aspect_ratio);
    assert_eq!((hints.aspect_ratio_width, hints.aspect_ratio_height), (4, 3));
    assert!(!unsafe { g.get_resize_hints.unwrap()(p, null_mut()) });

    assert_eq!(adjust(&g, p, 1000, 1000), Some((1000, 750)), "the aspect kept");
    assert_eq!(adjust(&g, p, 0, 0), Some((400, 300)), "a zero size, the smallest");
    assert_eq!(adjust(&g, p, u32::MAX, u32::MAX), Some((1600, 1200)), "a huge size, the largest");
    assert!(!unsafe { g.adjust_size.unwrap()(p, null_mut(), null_mut()) });
    assert!(!unsafe { g.get_size.unwrap()(p, null_mut(), null_mut()) });

    assert!(!unsafe { g.set_size.unwrap()(p, 0, 0) });
    assert!(!unsafe { g.set_size.unwrap()(p, MAX_SIDE + 1, u32::MAX) });
    assert!(!unsafe { g.set_size.unwrap()(p, 1000, 1000) }, "a size adjust_size would change");
    assert!(unsafe { g.set_size.unwrap()(p, 1000, 750) });
    assert_eq!(size(&g, p), Some((1000, 750)));
    assert!(!unsafe { g.set_scale.unwrap()(p, f64::NAN) } && !unsafe { g.set_scale.unwrap()(p, 0.0) } && !unsafe { g.set_scale.unwrap()(p, 8.5) } && !unsafe { g.set_scale.unwrap()(p, 1e9) });
    assert!(unsafe { g.set_scale.unwrap()(p, 2.0) });

    // Not shown before it has a window; then only this system's window, not null, and once.
    assert!(!gp(g.show));
    assert!(!unsafe { g.set_parent.unwrap()(p, null()) });
    assert!(!unsafe { g.set_parent.unwrap()(p, &window(NATIVE, 0)) });
    assert!(!unsafe { g.set_parent.unwrap()(p, &clap_window { api: null(), specific: clap_window_handle { ptr: 0x1000 as *mut c_void } }) });
    for other in OTHERS.into_iter().filter(|a| *a != NATIVE) {
        assert!(!unsafe { g.set_parent.unwrap()(p, &window(other, 0x1000)) });
    }
    assert!(unsafe { g.set_parent.unwrap()(p, &window(NATIVE, 0x1000)) });
    assert!(!unsafe { g.set_parent.unwrap()(p, &window(NATIVE, 0x2000)) }, "attached once");
    assert!(gp(g.show) && gp(g.show) && gp(g.hide) && gp(g.hide));
    unsafe { g.suggest_title.unwrap()(p, c"embedded".as_ptr()) }; // a floating window's: not passed on
    assert_eq!(calls(), ["size 1000x750", "scale 2", &format!("attach {}", parent_of(0x1000)), "show true", "show true", "show false", "show false"]);

    unsafe { g.destroy.unwrap()(p) };
    unsafe { g.destroy.unwrap()(p) };
    assert_eq!(DROPPED.load(SeqCst), 1);
    assert_eq!(size(&g, p), None, "gone after its destroy");

    // A new editor after a destroy, and one the host never destroys: dropped with the plugin.
    assert!(unsafe { g.create.unwrap()(p, NATIVE.as_ptr(), false) });
    drop(h);
    assert_eq!((MADE.load(SeqCst), DROPPED.load(SeqCst)), (2, 2));
}

fn floating_life() {
    let h = Harness::new(&clap_entry, c"test.floating", 48000.0, 64).unwrap();
    let (g, p) = (gui(&h), h.plugin());
    let gp = |f: Option<unsafe extern "C" fn(*const clap_plugin) -> bool>| unsafe { f.unwrap()(p) };
    assert_eq!(preferred(&g, p), Some((NATIVE, true)), "a floating-only editor");
    assert!(!unsafe { g.is_api_supported.unwrap()(p, NATIVE.as_ptr(), false) });
    assert!(!unsafe { g.create.unwrap()(p, NATIVE.as_ptr(), false) });
    assert!(unsafe { g.is_api_supported.unwrap()(p, c"".as_ptr(), true) }, "a blank API is the plugin's choice when floating");
    assert!(unsafe { g.create.unwrap()(p, null(), true) });
    assert_eq!(size(&g, p), Some((1, MAX_SIDE)), "the editor's own size, kept within bounds");
    assert!(!gp(g.can_resize), "resizing is an embedded editor's (CLAP)");
    assert_eq!(adjust(&g, p, 1000, 750), None);
    assert!(!unsafe { g.set_size.unwrap()(p, 1, MAX_SIDE) });
    assert!(!unsafe { g.set_parent.unwrap()(p, &window(NATIVE, 0x1000)) }, "a floating window has no parent");
    assert!(!unsafe { g.set_transient.unwrap()(p, &window(NATIVE, 0x1000)) });
    unsafe { g.suggest_title.unwrap()(p, null()) };
    let long = std::ffi::CString::new("é".repeat(1000)).unwrap();
    unsafe { g.suggest_title.unwrap()(p, long.as_ptr()) };
    unsafe { g.suggest_title.unwrap()(p, c"\xff\xfe".as_ptr()) }; // not UTF-8
    assert!(gp(g.show) && gp(g.hide));
    assert_eq!(calls(), ["title 256 true", "title 2 true", "show true", "show false"]);

    // A panicking editor is dropped, not the host: later calls are refused until a new create.
    PANIC.store(true, SeqCst);
    assert!(!gp(g.show));
    assert_eq!(size(&g, p), None);
    assert!(unsafe { g.create.unwrap()(p, null(), true) });
    unsafe { g.destroy.unwrap()(p) };
    assert_eq!(calls(), Vec::<String>::new());
}

fn offered_only_with_a_gui() {
    let h = Harness::new(&clap_entry, c"test.without", 48000.0, 64).unwrap();
    assert!(unsafe { h.extension::<clap_plugin_gui>(CLAP_EXT_GUI.to_bytes_with_nul()) }.is_none());
    let h = Harness::new(&clap_entry, c"test.embedded", 48000.0, 64).unwrap();
    let (g, p) = (gui(&h), h.plugin());
    assert!(!unsafe { g.is_api_supported.unwrap()(p, null(), true) }, "no floating window");
    assert!(!unsafe { g.get_preferred_api.unwrap()(p, null_mut(), null_mut()) });
    assert!(!unsafe { g.create.unwrap()(null(), NATIVE.as_ptr(), false) });
    assert!(!unsafe { g.show.unwrap()(null()) });
    unsafe { g.destroy.unwrap()(null()) };
}

/// Linux with no X server (Wayland alone): nothing to embed into, so the editor floats on Wayland.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn wayland_alone_floats() {
    std::env::remove_var("DISPLAY");
    std::env::set_var("WAYLAND_DISPLAY", "wayland-0");
    let both = Harness::new(&clap_entry, c"test.both", 48000.0, 64).unwrap();
    let (g, p) = (gui(&both), both.plugin());
    assert_eq!(preferred(&g, p), Some((CLAP_WINDOW_API_WAYLAND, true)));
    assert!(!unsafe { g.is_api_supported.unwrap()(p, CLAP_WINDOW_API_X11.as_ptr(), false) });
    assert!(!unsafe { g.create.unwrap()(p, CLAP_WINDOW_API_X11.as_ptr(), false) });
    assert!(unsafe { g.create.unwrap()(p, CLAP_WINDOW_API_WAYLAND.as_ptr(), true) });
    unsafe { g.destroy.unwrap()(p) };
    let embedded = Harness::new(&clap_entry, c"test.embedded", 48000.0, 64).unwrap();
    assert_eq!(preferred(&gui(&embedded), embedded.plugin()), None, "an embedded-only editor has no way to show");
    std::env::remove_var("WAYLAND_DISPLAY");
    assert_eq!(preferred(&g, p), None, "no display at all");
}

/// Leaked gestures left open by an editor are ended when the host hides, destroys, or trips a panic in the editor.
fn leaked_gestures_end_on_hide_destroy_and_panic() {
    let mut h = Harness::new(&clap_entry, c"test.floating", 48000.0, 64).unwrap();
    let g = gui(&h);
    let gp = |h: &Harness, f: Option<unsafe extern "C" fn(*const clap_plugin) -> bool>| unsafe { f.unwrap()(h.plugin()) };
    let drain = |h: &mut Harness| -> Vec<Sent> {
        h.process(&mut [], &mut [vec![0.0; 64], vec![0.0; 64]], &[]);
        h.sent().to_vec()
    };

    // Hide ends a leaked gesture.
    assert!(unsafe { g.create.unwrap()(h.plugin(), null(), true) });
    assert!(gp(&h, g.show));
    let controls = LAST_CONTROLS.lock().unwrap().clone().unwrap();
    assert!(controls.gesture(1, true));
    assert!(drain(&mut h).contains(&Sent::Gesture { time: 0, id: 1, begin: true }));
    assert!(gp(&h, g.hide));
    assert!(drain(&mut h).contains(&Sent::Gesture { time: 0, id: 1, begin: false }), "hide must end leaked gesture");

    // Destroy ends a leaked gesture.
    assert!(gp(&h, g.show));
    assert!(controls.gesture(1, true));
    assert!(drain(&mut h).contains(&Sent::Gesture { time: 0, id: 1, begin: true }));
    unsafe { g.destroy.unwrap()(h.plugin()) };
    assert!(drain(&mut h).contains(&Sent::Gesture { time: 0, id: 1, begin: false }), "destroy must end leaked gesture");

    // Panic in an editor callback ends a leaked gesture.
    assert!(unsafe { g.create.unwrap()(h.plugin(), null(), true) });
    assert!(gp(&h, g.show));
    let controls = LAST_CONTROLS.lock().unwrap().clone().unwrap();
    assert!(controls.gesture(1, true));
    assert!(drain(&mut h).contains(&Sent::Gesture { time: 0, id: 1, begin: true }));
    PANIC.store(true, SeqCst);
    assert!(!gp(&h, g.show));
    assert!(drain(&mut h).contains(&Sent::Gesture { time: 0, id: 1, begin: false }), "panic must end leaked gesture");
    let _ = calls();
}

/// One test: the Linux cases change the environment the plugin reads, which no other thread may read meanwhile.
#[test]
fn gui_lifecycle_and_hostile_host() {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    std::env::set_var("DISPLAY", ":0");
    embedded_life();
    floating_life();
    offered_only_with_a_gui();
    leaked_gestures_end_on_hide_destroy_and_panic();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    wayland_alone_floats();
    let made = MADE.load(SeqCst);
    assert_eq!(DROPPED.load(SeqCst), made, "every editor made was dropped");
}
