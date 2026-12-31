// SPDX-License-Identifier: AGPL-3.0-or-later
//! The built Oscairn.clap's editor in a host's window, as a DAW has it (#304), while an audio thread of the host's plays
//! blocks all along: made, put in the window, shown, sized, given keys and clicks, a Performance picked in it that then
//! plays and is in the state, hidden, closed, opened again, and closed by the plugin's end; and the window of a plugin in
//! the DAW's process, which the UI asks for with `window.show`. The window is an NSWindow that
//! is never on the screen, or an X11 one; with no display an Xvfb is started, and with none of those it is skipped (77).
//!
//!   clap_gui Oscairn.clap's-binary basic-synth.clap clap-fixture
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)] // a test: a panic is its failure

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::{entry::*, events::*, ext::gui::*, ext::state::*, factory::plugin_factory::*, host::clap_host, plugin::clap_plugin, process::*, stream::*, version::CLAP_VERSION};
use oscairn_control::local_socket::LocalClient;
use oscairn_control::session::{ChainPlace, PartInput};
use oscairn_control::Session;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};
use window::Window;

#[cfg(unix)]
extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}
#[cfg(unix)]
unsafe fn load_entry(path: &CStr) -> &'static clap_plugin_entry {
    // SAFETY: the caller's path, and the entry it names.
    unsafe {
        let library = dlopen(path.as_ptr(), 2); // RTLD_NOW
        assert!(!library.is_null(), "{} loads", path.to_string_lossy());
        dlsym(library, c"clap_entry".as_ptr()).cast::<clap_plugin_entry>().as_ref().unwrap()
    }
}
#[cfg(windows)]
unsafe fn load_entry(path: &CStr) -> &'static clap_plugin_entry {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    // SAFETY: the caller's path, and the entry it names.
    unsafe {
        let library = LoadLibraryA(path.as_ptr().cast());
        assert!(library != std::ptr::null_mut(), "{} loads", path.to_string_lossy());
        let entry = GetProcAddress(library, c"clap_entry".as_ptr().cast());
        std::mem::transmute::<_, &'static clap_plugin_entry>(entry.unwrap())
    }
}

/// A key the test presses.
#[derive(Clone, Copy)]
enum Key {
    Down,
    Return,
    Escape,
    Space,
}
/// A picture of the editor: its size in pixels, and 0x00RRGGBB from the top left.
struct Picture {
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}
impl Picture {
    /// The color at a place in design units of a view `width` of them wide.
    fn at(&self, x: usize, y: usize, width: usize) -> [u32; 3] {
        let scale = self.width / width;
        let p = self.pixels[y * scale * self.width + x * scale];
        [p >> 16 & 255, p >> 8 & 255, p & 255]
    }
}

#[cfg(target_os = "macos")]
mod window {
    use super::*;
    use objc2::encode::{Encode, Encoding};
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send, sel};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Pair(f64, f64);
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect(Pair, Pair);
    // SAFETY: CGPoint's shape and name; a CGSize is only ever inside a rectangle here.
    unsafe impl Encode for Pair {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }
    // SAFETY: CGRect's.
    unsafe impl Encode for Rect {
        const ENCODING: Encoding = Encoding::Struct("CGRect", &[Pair::ENCODING, Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING])]);
    }

    pub const API: &CStr = CLAP_WINDOW_API_COCOA;
    pub struct Window(*mut AnyObject);

    impl Window {
        /// Never ordered in, so never seen.
        pub fn new() -> Option<Window> {
            // SAFETY: AppKit's calls on the main thread, here and below.
            unsafe {
                let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                let _: Bool = msg_send![app, setActivationPolicy: 2isize]; // no Dock icon, no menu bar
                let window: *mut AnyObject = msg_send![class!(NSWindow), alloc];
                let window: *mut AnyObject = msg_send![window, initWithContentRect: Rect(Pair(0., 0.), Pair(1400., 900.)), styleMask: 1usize, backing: 2usize, defer: Bool::YES];
                Some(Window(window))
            }
        }
        fn content(&self) -> *mut AnyObject {
            // SAFETY: as above.
            unsafe { msg_send![self.0, contentView] }
        }
        pub fn parent(&self) -> clap_window {
            clap_window { api: API.as_ptr(), specific: clap_window_handle { cocoa: self.content().cast() } }
        }
        fn view(&self) -> *mut AnyObject {
            // SAFETY: as above.
            unsafe {
                let views: *mut AnyObject = msg_send![self.content(), subviews];
                msg_send![views, firstObject]
            }
        }
        pub fn embeds(&self) -> bool {
            !self.view().is_null()
        }
        pub fn shown(&self) -> bool {
            // SAFETY: as above.
            let hidden: Bool = unsafe { msg_send![self.view(), isHidden] };
            !hidden.as_bool()
        }
        fn bounds(&self) -> Rect {
            // SAFETY: as above.
            unsafe { msg_send![self.view(), bounds] }
        }
        pub fn size(&self) -> (u32, u32) {
            let Rect(_, Pair(w, h)) = self.bounds();
            (w as u32, h as u32)
        }
        /// What other threads asked of the main one.
        pub fn pump(&self) {
            // SAFETY: as above.
            unsafe {
                let now: *mut AnyObject = msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: 0.005f64];
                let run: *mut AnyObject = msg_send![class!(NSRunLoop), currentRunLoop];
                let _: () = msg_send![run, runUntilDate: now];
            }
        }
        /// Drawn in strips, as AppKit asks a view for what was changed alone.
        pub fn picture(&self) -> Picture {
            let Rect(_, Pair(width, height)) = self.bounds();
            let mut all = Picture { width: 0, height: 0, pixels: vec![] };
            for n in 0..4 {
                let strip = (height / 4.).floor();
                let (bottom, high) = if n == 3 { (0., height - 3. * strip) } else { (height - strip * f64::from(n + 1), strip) };
                let part = self.part(Rect(Pair(0., bottom), Pair(width, high)));
                all.width = part.width;
                all.height += part.height;
                all.pixels.extend(part.pixels);
            }
            all
        }
        fn part(&self, bounds: Rect) -> Picture {
            // SAFETY: as above; the rows are the picture's own, read while it lives.
            unsafe {
                let view = self.view();
                let rep: *mut AnyObject = msg_send![view, bitmapImageRepForCachingDisplayInRect: bounds];
                let _: () = msg_send![view, cacheDisplayInRect: bounds, toBitmapImageRep: rep];
                let (w, h): (isize, isize) = (msg_send![rep, pixelsWide], msg_send![rep, pixelsHigh]);
                let (row, bits): (isize, isize) = (msg_send![rep, bytesPerRow], msg_send![rep, bitsPerPixel]);
                let format: usize = msg_send![rep, bitmapFormat];
                assert!(bits == 32 && format & 1 == 0, "alpha last: {bits} bits, format {format}");
                let data: *const u8 = msg_send![rep, bitmapData];
                let at = |x: isize, y: isize, n: isize| u32::from(*data.offset(y * row + x * 4 + n));
                let little = format & (1 << 8) != 0; // 32-bit words, little-endian: the bytes the other way round
                let one = |x, y| if little { at(x, y, 3) << 16 | at(x, y, 2) << 8 | at(x, y, 1) } else { at(x, y, 0) << 16 | at(x, y, 1) << 8 | at(x, y, 2) };
                Picture { width: w as usize, height: h as usize, pixels: (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| one(x, y)).collect() }
            }
        }
        pub fn key(&self, key: Key) {
            let text = match key {
                Key::Down => c"\u{f701}",
                Key::Return => c"\r",
                Key::Escape => c"\u{1b}",
                Key::Space => c" ",
            };
            // SAFETY: as above.
            unsafe {
                let text: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()];
                for (kind, down) in [(10usize, true), (11, false)] {
                    let event: *mut AnyObject = msg_send![class!(NSEvent), keyEventWithType: kind, location: Pair(0., 0.), modifierFlags: 0usize, timestamp: 0f64, windowNumber: 0isize,
                        context: null::<AnyObject>(), characters: text, charactersIgnoringModifiers: text, isARepeat: Bool::NO, keyCode: 0u16];
                    let _: () = if down { msg_send![self.view(), keyDown: event] } else { msg_send![self.view(), keyUp: event] };
                }
            }
        }
        /// A click at a place from the top left.
        pub fn click(&self, x: i16, y: i16) {
            let Rect(_, Pair(_, height)) = self.bounds();
            // SAFETY: as above; the event's place is in the window's own coordinates.
            unsafe {
                let at: Pair = msg_send![self.view(), convertPoint: Pair(x.into(), height - f64::from(y)), toView: null::<AnyObject>()];
                for (kind, what) in [(5usize, sel!(mouseMoved:)), (1, sel!(mouseDown:)), (2, sel!(mouseUp:))] {
                    let event: *mut AnyObject = msg_send![class!(NSEvent), mouseEventWithType: kind, location: at, modifierFlags: 0usize, timestamp: 0f64, windowNumber: 0isize,
                        context: null::<AnyObject>(), eventNumber: 0isize, clickCount: 1isize, pressure: 0f32];
                    let _: *mut AnyObject = msg_send![self.view(), performSelector: what, withObject: event];
                }
            }
        }
        pub fn key_came_back(&self) -> Option<bool> {
            None // the responder chain is AppKit's
        }
        /// A plugin in the DAW's process has no window here: AppKit is the DAW's main thread's.
        pub fn plugins_window(&self, _: &str) -> Option<bool> {
            None
        }
        pub fn close_plugins_window(&self, _: &str) {}
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod window {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use x11rb::connection::Connection;
    use x11rb::protocol::{xproto::*, Event};
    use x11rb::rust_connection::RustConnection;

    pub const API: &CStr = CLAP_WINDOW_API_X11;
    pub struct Window {
        x: RustConnection,
        id: u32,
        server: Option<Child>,
    }
    impl Drop for Window {
        fn drop(&mut self) {
            if let Some(server) = &mut self.server {
                let _ = server.kill();
                let _ = server.wait();
            }
        }
    }
    /// An X server of the test's own, for a display it then names.
    fn own_server() -> Option<Child> {
        let mut server = Command::new("Xvfb").args(["-displayfd", "1", "-screen", "0", "1600x1000x24", "-nolisten", "tcp"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let mut display = String::new();
        BufReader::new(server.stdout.take()?).read_line(&mut display).ok()?;
        std::env::set_var("DISPLAY", format!(":{}", display.trim()));
        Some(server)
    }

    impl Window {
        pub fn new() -> Option<Window> {
            let server = if std::env::var_os("DISPLAY").is_none() { Some(own_server()?) } else { None };
            let (x, screen) = x11rb::connect(None).expect("the display takes a connection");
            let root = x.setup().roots[screen].root;
            let id = x.generate_id().unwrap();
            let with = CreateWindowAux::new().override_redirect(1).event_mask(EventMask::KEY_PRESS);
            x.create_window(0, id, root, 0, 0, 1400, 900, 0, WindowClass::INPUT_OUTPUT, 0, &with).unwrap().check().unwrap();
            x.map_window(id).unwrap().check().unwrap();
            Some(Window { x, id, server })
        }
        pub fn parent(&self) -> clap_window {
            clap_window { api: API.as_ptr(), specific: clap_window_handle { x11: self.id.into() } }
        }
        fn child(&self) -> Option<u32> {
            self.x.query_tree(self.id).unwrap().reply().unwrap().children.first().copied()
        }
        pub fn embeds(&self) -> bool {
            self.child().is_some()
        }
        pub fn shown(&self) -> bool {
            self.x.get_window_attributes(self.child().unwrap()).unwrap().reply().unwrap().map_state == MapState::VIEWABLE
        }
        pub fn size(&self) -> (u32, u32) {
            let g = self.x.get_geometry(self.child().unwrap()).unwrap().reply().unwrap();
            (g.width.into(), g.height.into())
        }
        pub fn pump(&self) {
            std::thread::sleep(Duration::from_millis(5));
        }
        pub fn picture(&self) -> Picture {
            let (w, h) = self.size();
            let image = self.x.get_image(ImageFormat::Z_PIXMAP, self.child().unwrap(), 0, 0, w as u16, h as u16, !0).unwrap().reply().unwrap();
            Picture { width: w as usize, height: h as usize, pixels: image.data.chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0])).collect() }
        }
        fn send(&self, mask: EventMask, event: impl Into<[u8; 32]>) {
            self.x.send_event(false, self.child().unwrap(), mask, event).unwrap().check().unwrap();
        }
        pub fn key(&self, key: Key) {
            let sym = match key {
                Key::Down => 0xff54,
                Key::Return => 0xff0d,
                Key::Escape => 0xff1b,
                Key::Space => 0x20,
            };
            let setup = self.x.setup();
            let map = self.x.get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1).unwrap().reply().unwrap();
            let at = map.keysyms.chunks(map.keysyms_per_keycode.into()).position(|k| k[0] == sym).expect("the keyboard has the key");
            let child = self.child().unwrap();
            let root = setup.roots[0].root;
            for (time, kind) in [(1, KEY_PRESS_EVENT), (2, KEY_RELEASE_EVENT)] {
                self.send(EventMask::KEY_PRESS, KeyPressEvent { response_type: kind, detail: setup.min_keycode + at as u8, sequence: 0, time, root, event: child, child: 0, root_x: 0, root_y: 0, event_x: 0, event_y: 0, state: KeyButMask::default(), same_screen: true });
            }
        }
        pub fn click(&self, x: i16, y: i16) {
            let (child, root) = (self.child().unwrap(), self.x.setup().roots[0].root);
            for kind in [BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT] {
                self.send(EventMask::BUTTON_PRESS, ButtonPressEvent { response_type: kind, detail: 1, sequence: 0, time: 0, root, event: child, child: 0, root_x: x, root_y: y, event_x: x, event_y: y, state: KeyButMask::default(), same_screen: true });
            }
        }
        /// Whether the window was handed a key the editor did not take.
        pub fn key_came_back(&self) -> Option<bool> {
            let mut came = false;
            while let Some(e) = self.x.poll_for_event().unwrap() {
                came |= matches!(e, Event::KeyPress(e) if e.event == self.id);
            }
            Some(came)
        }
        fn titled(&self, title: &str) -> Option<u32> {
            let root = self.x.setup().roots[0].root;
            let name = |w| self.x.get_property(false, w, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 100).unwrap().reply().map(|p| p.value);
            self.x.query_tree(root).unwrap().reply().unwrap().children.into_iter().find(|&w| name(w).is_ok_and(|n| n == title.as_bytes()))
        }
        /// Whether a plugin's window of this title is on the screen.
        pub fn plugins_window(&self, title: &str) -> Option<bool> {
            let shows = |w| self.x.get_window_attributes(w).unwrap().reply().is_ok_and(|a| a.map_state == MapState::VIEWABLE);
            Some(self.titled(title).is_some_and(shows))
        }
        /// Closes it as a window manager does for a person: asks the window to.
        pub fn close_plugins_window(&self, title: &str) {
            let window = self.titled(title).unwrap();
            let atom = |name: &[u8]| self.x.intern_atom(false, name).unwrap().reply().unwrap().atom;
            let ask = ClientMessageEvent::new(32, window, atom(b"WM_PROTOCOLS"), [atom(b"WM_DELETE_WINDOW"), 0, 0, 0, 0]);
            self.x.send_event(false, window, EventMask::NO_EVENT, ask).unwrap().check().unwrap();
        }
    }
}

#[cfg(target_os = "windows")]
mod window {
    use super::*;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub const API: &CStr = CLAP_WINDOW_API_WIN32;
    pub struct Window {
        hwnd: HWND,
    }
    impl Drop for Window {
        fn drop(&mut self) {
            // SAFETY: our window.
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
    impl Window {
        pub fn new() -> Option<Window> {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: a window of this thread, its messages run here.
            let hwnd = unsafe { CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 1400, 900, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) };
            if hwnd.is_null() {
                return None;
            }
            Some(Window { hwnd })
        }
        pub fn parent(&self) -> clap_window {
            clap_window { api: API.as_ptr(), specific: clap_window_handle { win32: self.hwnd.cast() } }
        }
        fn child(&self) -> Option<HWND> {
            // SAFETY: our window.
            let child = unsafe { GetWindow(self.hwnd, GW_CHILD) };
            if child.is_null() { None } else { Some(child) }
        }
        pub fn embeds(&self) -> bool {
            self.child().is_some()
        }
        pub fn shown(&self) -> bool {
            self.child().is_some_and(|c| unsafe { IsWindowVisible(c) } != 0)
        }
        pub fn size(&self) -> (u32, u32) {
            let mut r = unsafe { std::mem::zeroed() };
            if let Some(c) = self.child() {
                // SAFETY: our child window, our rect.
                unsafe { GetClientRect(c, &mut r) };
            }
            ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
        }
        pub fn pump(&self) {
            // SAFETY: messages of this thread.
            unsafe {
                let mut m = std::mem::zeroed();
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        pub fn picture(&self) -> Picture {
            let (w, h) = self.size();
            let child = self.child().unwrap();
            // SAFETY: the child's device context, its pixels.
            let dc = unsafe { GetDC(child) };
            let mut pixels = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                for x in 0..w {
                    let c = unsafe { GetPixel(dc, x as i32, y as i32) };
                    pixels.push(((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)); // BGR→RGB
                }
            }
            unsafe { ReleaseDC(child, dc) };
            Picture { width: w as usize, height: h as usize, pixels }
        }
        pub fn key(&self, key: Key) {
            const VK_RETURN: u32 = 0x0D;
            const VK_ESCAPE: u32 = 0x1B;
            const VK_SPACE: u32 = 0x20;
            const VK_DOWN: u32 = 0x28;
            let vk = match key {
                Key::Down => VK_DOWN,
                Key::Return => VK_RETURN,
                Key::Escape => VK_ESCAPE,
                Key::Space => VK_SPACE,
            };
            if let Some(child) = self.child() {
                // SAFETY: messages to our child.
                unsafe {
                    PostMessageW(child, WM_KEYDOWN, vk as usize, 0);
                    PostMessageW(child, WM_KEYUP, vk as usize, 0);
                }
            }
        }
        pub fn click(&self, x: i16, y: i16) {
            if let Some(child) = self.child() {
                let lparam = (x as u16 as isize) | ((y as u16 as isize) << 16);
                // SAFETY: messages to our child.
                unsafe {
                    PostMessageW(child, WM_LBUTTONDOWN, 1, lparam);
                    PostMessageW(child, WM_LBUTTONUP, 0, lparam);
                }
            }
        }
        pub fn key_came_back(&self) -> Option<bool> {
            // On Windows, keys that the editor does not handle come back as WM_KEYDOWN on the parent; not tracked here.
            None
        }
        pub fn plugins_window(&self, title: &str) -> Option<bool> {
            let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: NUL-terminated UTF-16 title.
            let hwnd = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
            Some(!hwnd.is_null() && unsafe { IsWindowVisible(hwnd) } != 0)
        }
        pub fn close_plugins_window(&self, title: &str) {
            let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: NUL-terminated UTF-16 title; WM_CLOSE asks the window to close.
            let hwnd = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
            if !hwnd.is_null() {
                unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
            }
        }
    }
}

/// What the plugin asked of its host.
static CALLED: AtomicBool = AtomicBool::new(false);
static DIRTY: AtomicBool = AtomicBool::new(false);
unsafe extern "C" fn mark_dirty(_: *const clap_host) {
    DIRTY.store(true, SeqCst);
}
unsafe extern "C" fn request_callback(_: *const clap_host) {
    CALLED.store(true, SeqCst);
}
static STATE: clap_host_state = clap_host_state { mark_dirty: Some(mark_dirty) };
unsafe extern "C" fn extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    // SAFETY: the plugin's NUL-ended ID.
    if unsafe { CStr::from_ptr(id) } == CLAP_EXT_STATE { (&raw const STATE).cast() } else { null() }
}
unsafe extern "C" fn no_request(_: *const clap_host) {}

struct Plugin<'a> {
    p: *const clap_plugin,
    gui: &'a clap_plugin_gui,
}
/// A call of the GUI's, on the main thread as all of this program but `audio`.
macro_rules! gui {
    ($plugin:expr, $call:ident $(, $arg:expr)*) => {
        // SAFETY: a live plugin, on the main thread, with arguments that outlive the call.
        unsafe { $plugin.gui.$call.unwrap()($plugin.p $(, $arg)*) }
    };
}
impl Plugin<'_> {
    fn new(factory: *const clap_plugin_factory, host: &clap_host) -> Self {
        // SAFETY: the module's factory, and the plugin it makes.
        unsafe {
            let p = (*factory).create_plugin.unwrap()(factory, host, c"org.oscairn.oscairn".as_ptr());
            assert!((*p).init.unwrap()(p) && (*p).activate.unwrap()(p, 48000.0, 1, FRAMES as u32) && (*p).start_processing.unwrap()(p));
            Plugin { p, gui: (*p).get_extension.unwrap()(p, CLAP_EXT_GUI.as_ptr()).cast::<clap_plugin_gui>().as_ref().expect("it has a GUI") }
        }
    }
    /// The host's idle turn: what the plugin asked to be called for.
    fn idle(&self, w: &Window) {
        w.pump();
        if CALLED.swap(false, SeqCst) {
            // SAFETY: as `gui!`.
            unsafe { (*self.p).on_main_thread.unwrap()(self.p) };
        }
    }
    fn until(&self, w: &Window, what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            self.idle(w);
        }
    }
    fn open(&self, w: &Window) {
        assert!(gui!(self, create, window::API.as_ptr(), false), "the editor is made");
        assert!(!gui!(self, create, window::API.as_ptr(), false), "one at a time");
        let (mut width, mut height) = (0, 0);
        assert!(gui!(self, get_size, &mut width, &mut height) && width > 0 && height > 0);
        assert!(gui!(self, set_parent, &w.parent()), "it takes the window");
        assert!(w.embeds() && w.size() == (width, height), "its view is in it, at its size");
        assert!(gui!(self, show) && w.shown());
    }
    fn close(&self, w: &Window) {
        gui!(self, destroy);
        assert!(!w.embeds(), "its view is out of the window");
        assert!(!gui!(self, show) && !gui!(self, set_size, 1000, 700), "and there is none to show or size");
        gui!(self, destroy); // twice does nothing
    }
    fn state(&self) -> Vec<u8> {
        unsafe extern "C" fn write(s: *const clap_ostream, data: *const c_void, size: u64) -> i64 {
            // SAFETY: the plugin's bytes, into the vector below.
            unsafe { (*(*s).ctx.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(data.cast(), size as usize)) };
            size as i64
        }
        let mut out = Vec::<u8>::new();
        let stream = clap_ostream { ctx: (&raw mut out).cast(), write: Some(write) };
        // SAFETY: as `gui!`.
        unsafe {
            let state = (*self.p).get_extension.unwrap()(self.p, CLAP_EXT_STATE.as_ptr()).cast::<clap_plugin_state>();
            assert!((*state).save.unwrap()(self.p, &stream));
        }
        out
    }
}

const FRAMES: usize = 256;
/// The host's audio thread: blocks one after another until `stop`, a note struck in every eighth. The loudest sample is kept in
/// `loudest`, as f32 bits, and the blocks counted.
fn audio(p: usize, stop: &AtomicBool, loudest: &AtomicU32, blocks: &AtomicU32) {
    let p = p as *const clap_plugin;
    unsafe extern "C" fn count(list: *const clap_input_events) -> u32 {
        // SAFETY: the option below.
        u32::from(unsafe { &*(*list).ctx.cast::<Option<clap_event_midi>>() }.is_some())
    }
    unsafe extern "C" fn event(list: *const clap_input_events, _: u32) -> *const clap_event_header {
        // SAFETY: as above.
        unsafe { &*(*list).ctx.cast::<Option<clap_event_midi>>() }.as_ref().map_or(null(), |e| &raw const e.header)
    }
    unsafe extern "C" fn refuse(_: *const clap_output_events, _: *const clap_event_header) -> bool {
        false
    }
    let header = clap_event_header { size: size_of::<clap_event_midi>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_MIDI, flags: 0 };
    while !stop.load(SeqCst) {
        let n = blocks.fetch_add(1, SeqCst);
        let struck = (n.is_multiple_of(8)).then_some(clap_event_midi { header, port_index: 0, data: [0x90, 60, 100] });
        let (mut left, mut right) = ([0f32; FRAMES], [0f32; FRAMES]);
        let mut channels = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut out = clap_audio_buffer { data32: channels.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
        let input = clap_input_events { ctx: (&raw const struck).cast_mut().cast(), size: Some(count), get: Some(event) };
        let output = clap_output_events { ctx: null_mut(), try_push: Some(refuse) };
        let block = clap_process { steady_time: -1, frames_count: FRAMES as u32, transport: null(), audio_inputs: null(), audio_outputs: &mut out, audio_inputs_count: 0, audio_outputs_count: 1, in_events: &input, out_events: &output };
        // SAFETY: an activated plugin, on the one thread that plays it; the block's all outlive the call.
        assert_eq!(unsafe { (*p).process.unwrap()(p, &block) }, CLAP_PROCESS_CONTINUE);
        let peak = left.iter().chain(&right).fold(0f32, |m, x| m.max(x.abs()));
        loudest.fetch_max(peak.to_bits(), SeqCst); // none is negative, so the bits order as the numbers do
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [clap, synth, fixture] = args.as_slice() else { panic!("usage: clap_gui Oscairn.clap's-binary basic-synth.clap clap-fixture") };
    let home = std::env::temp_dir().join(format!("ocg-{}", std::process::id())); // short: a socket's whole path has 103 bytes on macOS
    let bundle = home.join("bundled");
    std::fs::create_dir_all(&bundle).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &home); // the library the test builds, not the user's
    std::env::set_var("OSCAIRN_CONFIG_HOME", home.join("config"));
    std::env::set_var("TMPDIR", &home);
    std::env::set_var("TEMP", &home);
    std::env::set_var("TMP", &home);
    std::env::set_var("OSCAIRN_BUNDLED_PLUGINS", &bundle);
    std::env::remove_var("OSCAIRN_CLAP_PERFORMANCE");
    std::env::remove_var("OSCAIRN_PLUGIN_WORKER");
    std::env::set_var("KICK_FIXTURE_X11", "1"); // core/clap-host/tests/Fixture.cpp: its effect has a window
    std::fs::copy(synth, bundle.join("synth.clap")).unwrap();
    let Some(w) = Window::new() else {
        println!("skipped: no display, and no Xvfb to start one");
        let _ = std::fs::remove_dir_all(&home);
        std::process::exit(77);
    };
    let mut s = Session::new(48000.0, 512).unwrap();
    let part = s.add_part("Synth", PartInput::default(), None).unwrap();
    let node = s.add("synth", synth, "").unwrap();
    s.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    s.save_performance_to_library("Picked Here in the DAW Editor", true).unwrap();
    drop(s);

    let host = clap_host {
        clap_version: CLAP_VERSION,
        host_data: null_mut(),
        name: c"clap_gui".as_ptr(),
        vendor: c"Oscairn".as_ptr(),
        url: c"".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: Some(extension),
        request_restart: Some(no_request),
        request_process: Some(no_request),
        request_callback: Some(request_callback),
    };
    let path = CString::new(clap.as_str()).unwrap();
    // SAFETY: the plugin's own entry and factory.
    let factory = unsafe {
        let entry = load_entry(&path);
        assert!(entry.init.unwrap()(path.as_ptr()));
        entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>()
    };
    let p = Plugin::new(factory, &host);
    let (stop, loudest, blocks) = (AtomicBool::new(false), AtomicU32::new(0), AtomicU32::new(0));
    std::thread::scope(|threads| {
        /// Ends the audio thread when a check fails too, which the scope would wait for.
        struct Stop<'a>(&'a AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, SeqCst);
            }
        }
        let _stop = Stop(&stop);
        let (at, stop, loudest, blocks) = (p.p as usize, &stop, &loudest, &blocks);
        threads.spawn(move || audio(at, stop, loudest, blocks));
        editor(&p, &w, loudest);
        plugins_window(&p, &w, &home, fixture);
        // It played all along.
        let before = blocks.load(SeqCst);
        p.until(&w, "the blocks go on", || blocks.load(SeqCst) > before + 3);
    });

    // The plugin's end takes an open editor with it: view, threads and the engine's socket.
    p.open(&w);
    // SAFETY: as `gui!`; nothing names it after.
    unsafe {
        (*p.p).stop_processing.unwrap()(p.p);
        (*p.p).deactivate.unwrap()(p.p);
        (*p.p).destroy.unwrap()(p.p);
    }
    assert!(!w.embeds(), "the view goes with its plugin");
    let left: Vec<_> = std::fs::read_dir(&home).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n.to_string_lossy().starts_with("oscairn-plugin-")).collect();
    assert!(left.is_empty(), "no work folder is left: {left:?}");
    let _ = std::fs::remove_dir_all(&home);
    println!("Oscairn.clap's editor opens in a host's window, picks a Performance and closes");
}

/// A plugin's own editor opens in its own window, asked for as the UI does, on the instance's socket.
fn plugins_window(p: &Plugin, w: &Window, home: &std::path::Path, fixture: &str) {
    let work = std::fs::read_dir(home).unwrap().map(|e| e.unwrap()).find(|e| e.file_name().to_string_lossy().starts_with("oscairn-plugin-")).expect("the instance's folder");
    let mut client = LocalClient::new();
    client.connect(&work.path().join("ui.sock")).unwrap();
    let mut call = |method: &str, params: &str| {
        let answer = client.call(method, params, Duration::from_secs(60)).unwrap();
        assert!(!answer.contains("\"error\""), "{method}: {answer}");
        answer
    };
    call("session.hello", "{}");
    let added = call("graph.add", &format!(r#"{{"name":"effect","path":"{fixture}","pluginId":"org.kick.test.effect"}}"#));
    let node: String = added.split("\"node\":").nth(1).expect("a node").chars().take_while(char::is_ascii_digit).collect();
    call("graph.commit", "{}");
    let info = call("window.info", &format!(r#"{{"node":{node}}}"#));
    if w.plugins_window("Its Own").is_none() {
        assert!(info.contains("\"available\":false"), "{info}");
        return;
    }
    assert!(info.contains("\"available\":true"), "{info}");
    for show in [true, false] {
        call("window.show", &format!(r#"{{"node":{node},"show":{show},"title":"Its Own"}}"#));
        p.until(w, &format!("the plugin's own window, shown: {show}"), || w.plugins_window("Its Own") == Some(show));
    }
    call("window.show", &format!(r#"{{"node":{node},"show":true,"title":"Its Own"}}"#));
    p.until(w, "it shows again", || w.plugins_window("Its Own") == Some(true));
    w.close_plugins_window("Its Own");
    p.until(w, "the person closes it", || w.plugins_window("Its Own") == Some(false));
}

fn editor(p: &Plugin, w: &Window, loudest: &AtomicU32) {
    // What it is: embedded, in the system's window alone.
    let (mut api, mut floating) = (null(), true);
    assert!(gui!(p, get_preferred_api, &mut api, &mut floating) && !floating);
    // SAFETY: the plugin's NUL-ended name.
    assert_eq!(unsafe { CStr::from_ptr(api) }, window::API);
    assert!(gui!(p, is_api_supported, api, false) && !gui!(p, is_api_supported, api, true) && !gui!(p, is_api_supported, CLAP_WINDOW_API_WAYLAND.as_ptr(), false));
    assert!(!gui!(p, create, api, true) && !gui!(p, create, null(), false), "floating and null are refused");
    // An API the platform does not support is refused.
    if cfg!(not(target_os = "windows")) {
        assert!(!gui!(p, create, CLAP_WINDOW_API_WIN32.as_ptr(), false), "Win32 is refused on this platform");
    }
    if cfg!(target_os = "windows") {
        assert!(!gui!(p, create, CLAP_WINDOW_API_X11.as_ptr(), false), "X11 is refused on Windows");
    }
    assert!(!gui!(p, set_parent, &w.parent()) && !gui!(p, show) && !gui!(p, hide), "nothing without an editor");
    p.close(w);

    p.open(w);
    assert!(!gui!(p, set_parent, &w.parent()), "in one window");
    // The Library, for nothing is picked: its first tab is chosen, in the accent color, at the top left.
    let orange = |[r, g, b]: [u32; 3]| r > 220 && (100..200).contains(&g) && b < 120;
    let (width, _) = w.size();
    p.until(w, "the Library shows, the right way up and in its colors", || orange(w.picture().at(13, 76, width as usize)));
    assert!(!orange(w.picture().at(13, w.size().1 as usize - 76, width as usize)));

    let mut hints = clap_gui_resize_hints { can_resize_horizontally: false, can_resize_vertically: false, preserve_aspect_ratio: true, aspect_ratio_width: 0, aspect_ratio_height: 0 };
    assert!(gui!(p, can_resize) && gui!(p, get_resize_hints, &mut hints) && hints.can_resize_horizontally && hints.can_resize_vertically && !hints.preserve_aspect_ratio);
    let (mut width, mut height) = (10, 10);
    assert!(gui!(p, adjust_size, &mut width, &mut height) && width >= 900 && height >= 620, "too small a size is adjusted: {width} by {height}");
    assert!(!gui!(p, set_size, 0, 0));
    for (width, height) in [(1380, 880), (1000, 700)] {
        assert!(gui!(p, set_size, width, height) && w.size() == (width, height));
        let (mut now, mut high) = (0, 0);
        assert!(gui!(p, get_size, &mut now, &mut high) && (now, high) == (width, height));
        p.until(w, "all of the new size is drawn", || {
            let picture = w.picture();
            let scale = picture.width / width as usize;
            assert_eq!(picture.height, height as usize * scale);
            picture.at(width as usize - 2, height as usize - 2, width as usize) != [0; 3] && orange(picture.at(13, 76, width as usize))
        });
    }

    // The space bar is the DAW's: it goes to its window, and does nothing here.
    w.key_came_back();
    w.key(Key::Space);
    p.until(w, "the DAW has its space bar", || w.key_came_back() != Some(false));

    // The one Performance, by the keys: the list's first row, opened.
    assert!(!DIRTY.load(SeqCst) && loudest.load(SeqCst) == 0, "nothing plays, nothing is to be saved");
    // Its long name in the list's first row, past both "Loading…" (#944) and "Browse the Catalog".
    p.until(w, "the Library lists it", || {
        let picture = w.picture();
        let text = |mut across: std::ops::Range<usize>| across.any(|x| (105..122).any(|y| picture.at(x, y, 1000)[0] > 150));
        text(305..400) && text(480..600)
    });
    let library = w.picture().pixels;
    w.key(Key::Down);
    w.key(Key::Return);
    p.until(w, "the Performance picked plays", || f32::from_bits(loudest.load(SeqCst)) > 0.01);
    p.until(w, "and the DAW is told to save", || DIRTY.load(SeqCst));
    let holds = |state: &[u8]| state.windows(11).any(|w| w == b"Picked Here");
    assert!(holds(&p.state()), "the state holds it");
    p.until(w, "and it shows", || w.picture().pixels != library);

    // By clicks: the Library shortcut in the top bar opens the Library (#954: no Home in DAW mode).
    w.key(Key::Escape);
    std::thread::sleep(Duration::from_millis(100));
    p.idle(w);
    w.click(102, 24); // the Library shortcut in the top bar
    p.until(w, "a click opens the Library", || orange(w.picture().at(13, 76, 1000)));

    assert!(gui!(p, hide) && !w.shown());
    assert!(gui!(p, show) && w.shown());
    p.close(w);
    DIRTY.store(false, SeqCst);

    // Again, on the Performance there now, and at once closed; the last one looks only.
    for _ in 0..5 {
        p.open(w);
        p.close(w);
    }
    p.open(w);
    p.until(w, "opened again it shows", || {
        let picture = w.picture();
        let first = picture.pixels[0];
        first != 0 && picture.pixels.iter().any(|&x| x != first)
    });
    p.close(w);
    p.idle(w);
    assert!(!DIRTY.load(SeqCst), "a look changes nothing to save");
    assert!(holds(&p.state()));
}
