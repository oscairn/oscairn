// SPDX-License-Identifier: AGPL-3.0-or-later
//! The editor's child HWND (embed.rs), all on the DAW's window thread but `present`'s InvalidateRect.

use super::{focus, key, pointer, tell_size, Pointer, Shared, Stroke, Task};
use slint::platform::{Key, PointerEventButton};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PatBlt, ScreenToClient, SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLACKNESS, DIB_RGB_COLORS, PAINTSTRUCT};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// (windows-sys has it with the common controls alone.)
const WM_MOUSELEAVE: u32 = 0x02A3;

/// What the window's procedure knows.
struct State {
    shared: Arc<Shared>,
    ui: Sender<Task>,
    /// The leave of the pointer is asked for.
    inside: Cell<bool>,
    /// Capture is held by our own button press (cleared before we call ReleaseCapture).
    captured: Cell<bool>,
    /// The character each key held gave, by scan code: a key's release has none.
    held: RefCell<[Option<char>; 256]>,
}

pub struct View {
    window: HWND,
    state: *mut State,
}

/// The system's, until the DAW says its own.
pub fn scale() -> f64 {
    // SAFETY: only asks.
    f64::from(unsafe { GetDpiForSystem() }).max(24.) / 96.
}

/// The window's class, this module's own by its name: another plugin may have this same code. The module stays loaded.
fn class() -> Option<&'static [u16]> {
    static CLASS: OnceLock<Option<Vec<u16>>> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let name: Vec<u16> = format!("OscairnEditor{:p}\0", &CLASS).encode_utf16().collect();
            let mut module = std::ptr::null_mut();
            // SAFETY: an address in this module, and a class whose name outlives the call.
            unsafe {
                if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN, class as *const u16, &mut module) == 0 {
                    return None;
                }
                let mut class: WNDCLASSW = std::mem::zeroed();
                class.lpfnWndProc = Some(procedure);
                class.hInstance = module;
                class.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
                class.lpszClassName = name.as_ptr();
                (RegisterClassW(&class) != 0).then_some(name)
            }
        })
        .as_deref()
}

/// Slint's text for a key without a character.
fn special(key: usize) -> Option<Key> {
    Some(match u16::try_from(key).ok()? {
        VK_UP => Key::UpArrow,
        VK_DOWN => Key::DownArrow,
        VK_LEFT => Key::LeftArrow,
        VK_RIGHT => Key::RightArrow,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_RETURN => Key::Return,
        VK_ESCAPE => Key::Escape,
        VK_BACK => Key::Backspace,
        VK_DELETE => Key::Delete,
        VK_TAB => {
            if held(VK_SHIFT) {
                Key::Backtab
            } else {
                Key::Tab
            }
        }
        _ => return None,
    })
}

fn held(key: u16) -> bool {
    // SAFETY: only asks.
    unsafe { GetKeyState(i32::from(key)) < 0 }
}

/// Paints what the system asks for, from the frame.
fn paint(window: HWND, s: &State) {
    // SAFETY: WM_PAINT's own calls; the bits are the frame's whole rows from the first painted, held while they are copied.
    unsafe {
        let mut paint: PAINTSTRUCT = std::mem::zeroed();
        let to = BeginPaint(window, &mut paint);
        let RECT { left, top, right, bottom } = paint.rcPaint;
        let cut = |n: i32| n.max(0) as u32;
        let frame = s.shared.frame();
        let ((x, y, w, h), _) = frame.rows((cut(left), cut(top), cut(right - left), cut(bottom - top)));
        if !to.is_null() {
            if let Some(bits) = frame.pixels.get(y as usize * frame.width as usize..).filter(|_| w > 0 && h > 0) {
                let mut info: BITMAPINFO = std::mem::zeroed();
                info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                info.bmiHeader.biWidth = frame.width as i32;
                info.bmiHeader.biHeight = -(h as i32); // from the top
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                info.bmiHeader.biCompression = BI_RGB;
                SetDIBitsToDevice(to, x as i32, y as i32, w, h, x as i32, 0, 0, h, bits.as_ptr().cast(), &info, DIB_RGB_COLORS);
                // Fill any uncovered strips to the right or bottom of the frame (e.g. during a resize).
                let fw = (x + w) as i32;
                let fh = (y + h) as i32;
                if right > fw {
                    PatBlt(to, fw, top, right - fw, bottom - top, BLACKNESS);
                }
                if bottom > fh {
                    PatBlt(to, left, fh, fw.min(right) - left, bottom - fh, BLACKNESS);
                }
            } else if right > left && bottom > top {
                PatBlt(to, left, top, right - left, bottom - top, BLACKNESS);
            }
        }
        drop(frame);
        EndPaint(window, &paint);
    }
}

/// A key's message; whether the UI took it.
fn typed(s: &State, message: u32, w: WPARAM, l: LPARAM) -> bool {
    let scan = (l >> 16 & 0xff) as usize;
    let again = l & 1 << 30 != 0;
    match message {
        WM_CHAR => {
            // Control's characters are the keys below, or the DAW's shortcuts.
            // shortcut: a character past U+FFFF comes in halves and is dropped, take both if a name needs one.
            let Some(c) = char::from_u32(w as u32).filter(|c| !c.is_control()) else {
                return !held(VK_CONTROL) && special(w).is_some();
            };
            if let Some(held) = s.held.borrow_mut().get_mut(scan) {
                *held = Some(c);
            }
            key(&s.shared, &s.ui, c.into(), if again { Stroke::Again } else { Stroke::Down })
        }
        WM_KEYDOWN => {
            let Some(k) = special(w).filter(|_| !held(VK_CONTROL)) else { return false };
            if let Some(slot) = s.held.borrow_mut().get_mut(scan) {
                *slot = Some(char::from(k));
            }
            key(&s.shared, &s.ui, char::from(k).into(), if again { Stroke::Again } else { Stroke::Down })
        }
        _ => {
            let character = s.held.borrow_mut().get_mut(scan).and_then(Option::take);
            let Some(c) = character.or_else(|| special(w).map(char::from)) else { return false };
            key(&s.shared, &s.ui, c.into(), Stroke::Up)
        }
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: null, or `View`'s state until that is dropped.
    let Some(s) = (unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const State).as_ref() }) else {
        // SAFETY: the system's own handling.
        return unsafe { DefWindowProcW(window, message, w, l) };
    };
    let (x, y) = ((l & 0xffff) as i16, (l >> 16 & 0xffff) as i16);
    let at = |what| pointer(&s.ui, what, x.into(), y.into());
    // SAFETY: the calls are about this live window, on its thread.
    unsafe {
        match message {
            WM_PAINT => paint(window, s),
            WM_ERASEBKGND => return 1,
            WM_MOUSEMOVE => {
                if !s.inside.replace(true) {
                    let mut leave = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: window, dwHoverTime: 0 };
                    TrackMouseEvent(&mut leave);
                }
                at(Pointer::Move);
            }
            WM_MOUSELEAVE => {
                s.inside.set(false);
                at(Pointer::Exit);
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                s.captured.set(true);
                SetFocus(window);
                SetCapture(window); // a drag goes on outside the window
                at(Pointer::Down(if message == WM_LBUTTONDOWN { PointerEventButton::Left } else { PointerEventButton::Right }));
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                at(Pointer::Up(if message == WM_LBUTTONUP { PointerEventButton::Left } else { PointerEventButton::Right }));
                if w & 3 == 0 {
                    // neither button is down (MK_LBUTTON, MK_RBUTTON)
                    s.captured.set(false);
                    ReleaseCapture();
                }
            }
            WM_CAPTURECHANGED => {
                if s.captured.replace(false) {
                    s.inside.set(false);
                    at(Pointer::Exit);
                }
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let mut p = POINT { x: x.into(), y: y.into() }; // on the screen, for these
                ScreenToClient(window, &mut p);
                let by = f32::from((w >> 16 & 0xffff) as i16) / 120. * 60.; // a line is 60 design units
                pointer(&s.ui, if message == WM_MOUSEWHEEL { Pointer::Scroll(0., by) } else { Pointer::Scroll(-by, 0.) }, p.x.into(), p.y.into());
            }
            WM_GETDLGCODE => return (DLGC_WANTARROWS | DLGC_WANTCHARS | DLGC_WANTTAB) as LRESULT,
            WM_SETFOCUS => focus(&s.ui, true),
            WM_KILLFOCUS => focus(&s.ui, false),
            WM_KEYDOWN | WM_KEYUP | WM_CHAR => {
                if !typed(s, message, w, l) {
                    SendMessageW(GetParent(window), message, w, l); // the DAW's
                }
            }
            // The DAW's window took this one with it.
            WM_NCDESTROY => {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                return DefWindowProcW(window, message, w, l);
            }
            _ => return DefWindowProcW(window, message, w, l),
        }
    }
    0
}

impl View {
    /// # Safety
    /// `parent` is a live HWND of this thread.
    pub unsafe fn new(parent: *mut c_void, (width, height): (u32, u32), scale: f64, shared: Arc<Shared>, ui: Sender<Task>) -> Result<View, String> {
        let class = class().ok_or("the editor's window has no class")?;
        let window = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), WS_CHILD | WS_CLIPSIBLINGS, 0, 0, width as i32, height as i32, parent, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
        if window.is_null() {
            return Err(format!("the editor's window could not be made: {}", std::io::Error::last_os_error()));
        }
        tell_size(&ui, width, height, scale);
        let state = Box::into_raw(Box::new(State { shared, ui, inside: Cell::new(false), captured: Cell::new(false), held: RefCell::new([None; 256]) }));
        SetWindowLongPtrW(window, GWLP_USERDATA, state as isize);
        Ok(View { window, state })
    }

    /// Shows what changed of the frame, called on the UI's thread, which ends before the view does.
    pub fn present(&self) -> Box<dyn Fn() + Send> {
        // SAFETY: the state is this view's own.
        let (window, shared) = (self.window as usize, unsafe { (*self.state).shared.clone() });
        Box::new(move || {
            let Some((x, y, w, h)) = shared.frame().changed.take() else { return };
            let changed = RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 };
            // SAFETY: only marks what is to be painted, from any thread; a window that is gone is refused.
            unsafe { InvalidateRect(window as HWND, &changed, 0) };
        })
    }

    pub fn resize(&self, width: u32, height: u32, scale: f64) {
        // SAFETY: the state is live, and the window or refused.
        unsafe {
            SetWindowPos(self.window, std::ptr::null_mut(), 0, 0, width as i32, height as i32, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            tell_size(&(*self.state).ui, width, height, scale);
        }
    }

    pub fn show(&self, visible: bool) {
        // SAFETY: the window is live, or refused.
        unsafe { ShowWindow(self.window, if visible { SW_SHOWNA } else { SW_HIDE }) };
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: the window is this view's while it has the view's state; the DAW may have destroyed it with its own.
        unsafe {
            if GetWindowLongPtrW(self.window, GWLP_USERDATA) == self.state as isize {
                DestroyWindow(self.window);
            }
            drop(Box::from_raw(self.state));
        }
    }
}
