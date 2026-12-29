// SPDX-License-Identifier: AGPL-3.0-or-later
//! The editor's NSView (embed.rs). Everything here is AppKit's, on the main thread, but `present`'s call to it.

use super::{focus, key, pointer, tell_size, Pointer, Shared, Stroke, Task};
use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel};
use slint::platform::PointerEventButton;
use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Size {
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    origin: Point,
    size: Size,
}
// SAFETY: AppKit's CGPoint, CGSize and CGRect.
unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: as above.
unsafe impl Encode for Size {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: as above.
unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]);
}
#[repr(C)]
struct Context(c_void);
// SAFETY: a CGContextRef points to one.
unsafe impl RefEncode for Context {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGContext", &[]));
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *const c_void;
    fn CFRelease(object: *const c_void);
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGColorSpaceSRGB: *const c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *const c_void;
    fn CGDataProviderCreateWithCFData(data: *const c_void) -> *const c_void;
    #[allow(clippy::too_many_arguments)]
    fn CGImageCreate(w: usize, h: usize, component_bits: usize, bits: usize, row: usize, space: *const c_void, info: u32, from: *const c_void, decode: *const f64, smooth: bool, intent: i32) -> *const c_void;
    fn CGContextDrawImage(context: *mut Context, rect: Rect, image: *const c_void);
    fn CGContextFillRect(context: *mut Context, rect: Rect);
    fn CGContextSetInterpolationQuality(context: *mut Context, quality: i32);
}

/// What the view's methods know; theirs until the view is dropped, when AppKit may still hold the NSView itself.
struct State {
    shared: Arc<Shared>,
    ui: Sender<Task>,
    /// Pixels in a point.
    scale: Cell<f64>,
    /// `show` is asked for and has not run.
    queued: Arc<AtomicBool>,
}

pub struct View {
    view: *mut AnyObject,
    state: *mut State,
}

/// AppKit scales.
pub fn scale() -> f64 {
    1.
}

/// The view's class. Objective-C has one set of names for the process, and another plugin may have this same code.
fn class() -> Option<&'static AnyClass> {
    static CLASS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *CLASS.get_or_init(|| {
        let mut class = ClassBuilder::new(&format!("OscairnEditor{:p}", &CLASS), class!(NSView))?;
        class.add_ivar::<*mut c_void>("state");
        // SAFETY: each has its method's arguments and result.
        unsafe {
            class.add_method(sel!(drawRect:), draw as extern "C" fn(_, _, _));
            class.add_method(sel!(oscairnShow:), show as extern "C" fn(_, _, _));
            class.add_method(sel!(viewDidMoveToWindow), rescaled as extern "C" fn(_, _));
            class.add_method(sel!(viewDidChangeBackingProperties), rescaled as extern "C" fn(_, _));
            class.add_method(sel!(isOpaque), yes as extern "C" fn(_, _) -> _);
            class.add_method(sel!(acceptsFirstResponder), yes as extern "C" fn(_, _) -> _);
            class.add_method(sel!(acceptsFirstMouse:), yes_to as extern "C" fn(_, _, _) -> _);
            class.add_method(sel!(becomeFirstResponder), focused as extern "C" fn(_, _) -> _);
            class.add_method(sel!(resignFirstResponder), unfocused as extern "C" fn(_, _) -> _);
            for s in [sel!(mouseDown:), sel!(rightMouseDown:), sel!(mouseUp:), sel!(rightMouseUp:), sel!(mouseDragged:), sel!(rightMouseDragged:), sel!(mouseMoved:), sel!(mouseExited:), sel!(scrollWheel:)] {
                class.add_method(s, mouse as extern "C" fn(_, _, _));
            }
            class.add_method(sel!(keyDown:), typed as extern "C" fn(_, _, _));
            class.add_method(sel!(keyUp:), typed as extern "C" fn(_, _, _));
        }
        Some(class.register())
    })
}

fn state(view: &AnyObject) -> Option<&State> {
    let ivar = view.class().instance_variable("state")?;
    // SAFETY: the ivar is this type's, null or `View`'s state until that is dropped.
    unsafe { ivar.load::<*mut c_void>(view).cast::<State>().as_ref() }
}

fn bounds(view: &AnyObject) -> Rect {
    // SAFETY: an NSView's.
    unsafe { msg_send![view, bounds] }
}

extern "C" fn yes(_: &AnyObject, _: Sel) -> Bool {
    Bool::YES
}
extern "C" fn yes_to(_: &AnyObject, _: Sel, _: *mut AnyObject) -> Bool {
    Bool::YES
}
extern "C" fn focused(view: &AnyObject, _: Sel) -> Bool {
    if let Some(s) = state(view) {
        focus(&s.ui, true);
    }
    Bool::YES
}
extern "C" fn unfocused(view: &AnyObject, _: Sel) -> Bool {
    if let Some(s) = state(view) {
        focus(&s.ui, false);
    }
    Bool::YES
}

/// The view is in a window, or on another display: its pixels are that one's.
extern "C" fn rescaled(view: &AnyObject, _: Sel) {
    let Some(s) = state(view) else { return };
    // SAFETY: an NSView's window, null or live.
    let scale: f64 = unsafe {
        let window: *mut AnyObject = msg_send![view, window];
        if window.is_null() {
            return;
        }
        msg_send![window, backingScaleFactor]
    };
    s.scale.set(scale.clamp(0.25, 8.));
    size_told(view, s);
    // Ensure AppKit paints once moved into a host window (e.g. AUv2 / ViewBridge where attach precedes windowing, #1005).
    // SAFETY: an NSView's method on the main thread.
    unsafe { msg_send![view, setNeedsDisplay: Bool::YES] }
}

fn size_told(view: &AnyObject, s: &State) {
    let (size, scale) = (bounds(view).size, s.scale.get());
    tell_size(&s.ui, (size.width * scale).round() as u32, (size.height * scale).round() as u32, scale);
}

/// What changed of the frame is to be drawn.
extern "C" fn show(view: &AnyObject, _: Sel, _: *mut AnyObject) {
    let Some(s) = state(view) else { return };
    s.queued.store(false, SeqCst);
    let Some((x, y, w, h)) = s.shared.frame().changed.take() else { return };
    let (scale, height) = (s.scale.get(), bounds(view).size.height);
    let rect = Rect {
        origin: Point { x: f64::from(x) / scale, y: height - f64::from(y + h) / scale },
        size: Size { width: f64::from(w) / scale, height: f64::from(h) / scale },
    };
    // SAFETY: an NSView's method.
    unsafe { msg_send![view, setNeedsDisplayInRect: rect] }
}

extern "C" fn draw(view: &AnyObject, _: Sel, dirty: Rect) {
    let Some(s) = state(view) else { return };
    // SAFETY: AppKit's current context, while it draws.
    let context: *mut Context = unsafe {
        let current: *mut AnyObject = msg_send![class!(NSGraphicsContext), currentContext];
        if current.is_null() {
            return;
        }
        msg_send![current, CGContext]
    };
    if context.is_null() {
        return;
    }
    let (scale, height) = (s.scale.get(), bounds(view).size.height);
    // The rows it asks for, from the top; `as` keeps what is out of range at its ends.
    let top = ((height - dirty.origin.y - dirty.size.height) * scale).floor() as u32;
    let bottom = ((height - dirty.origin.y) * scale).ceil() as u32;
    let left = (dirty.origin.x * scale).floor() as u32;
    let right = ((dirty.origin.x + dirty.size.width) * scale).ceil() as u32;
    let ((x, y, w, h), bytes) = {
        let frame = s.shared.frame();
        let (area, rows) = frame.rows((left, top, right.saturating_sub(left), bottom.saturating_sub(top)));
        (area, rows.flatten().flat_map(|p| p.0.to_le_bytes()).collect::<Vec<u8>>())
    };
    // SAFETY: `bytes` are h rows of w pixels, copied by CFDataCreate; what is made here is released here.
    unsafe {
        CGContextFillRect(context, dirty); // black, where the frame is smaller than the view yet
        if w == 0 || h == 0 {
            return;
        }
        let data = CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
        if data.is_null() {
            return;
        }
        let from = CGDataProviderCreateWithCFData(data);
        let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        // 6 | 2 << 12: no alpha, first, in little-endian words.
        let image = CGImageCreate(w as usize, h as usize, 8, 32, w as usize * 4, space, 6 | 2 << 12, from, std::ptr::null(), false, 0);
        if !image.is_null() {
            CGContextSetInterpolationQuality(context, 1); // none
            let origin = Point { x: f64::from(x) / scale, y: height - f64::from(y + h) / scale };
            CGContextDrawImage(context, Rect { origin, size: Size { width: f64::from(w) / scale, height: f64::from(h) / scale } }, image);
        }
        for made in [image, space, from, data] {
            if !made.is_null() {
                CFRelease(made);
            }
        }
    }
}

extern "C" fn mouse(view: &AnyObject, what: Sel, event: *mut AnyObject) {
    let (Some(s), false) = (state(view), event.is_null()) else { return };
    // SAFETY: an NSEvent of the mouse's.
    let at: Point = unsafe {
        let in_window: Point = msg_send![event, locationInWindow];
        msg_send![view, convertPoint: in_window, fromView: std::ptr::null::<AnyObject>()]
    };
    let what = if what == sel!(mouseDown:) {
        Pointer::Down(PointerEventButton::Left)
    } else if what == sel!(rightMouseDown:) {
        Pointer::Down(PointerEventButton::Right)
    } else if what == sel!(mouseUp:) {
        Pointer::Up(PointerEventButton::Left)
    } else if what == sel!(rightMouseUp:) {
        Pointer::Up(PointerEventButton::Right)
    } else if what == sel!(mouseExited:) {
        Pointer::Exit
    } else if what == sel!(scrollWheel:) {
        // SAFETY: an NSEvent of the wheel's.
        let (x, y, precise): (f64, f64, Bool) = unsafe { (msg_send![event, scrollingDeltaX], msg_send![event, scrollingDeltaY], msg_send![event, hasPreciseScrollingDeltas]) };
        let by = if precise.as_bool() { 1. } else { 60. }; // a wheel's are lines
        Pointer::Scroll((x * by) as f32, (y * by) as f32)
    } else {
        Pointer::Move
    };
    let scale = s.scale.get();
    pointer(&s.ui, what, at.x * scale, (bounds(view).size.height - at.y) * scale);
}

extern "C" fn typed(view: &AnyObject, what: Sel, event: *mut AnyObject) {
    if event.is_null() {
        return;
    }
    let down = what == sel!(keyDown:);
    // SAFETY: an NSEvent of a key's; its characters live as long as it does.
    let taken = state(view).is_some_and(|s| unsafe {
        let flags: usize = msg_send![event, modifierFlags];
        let characters: *mut AnyObject = msg_send![event, characters];
        let command_or_control = flags & (1 << 20 | 1 << 18) != 0;
        if characters.is_null() || (down && command_or_control) {
            return false;
        }
        let utf8: *const c_char = msg_send![characters, UTF8String];
        if utf8.is_null() {
            return false;
        }
        let again: Bool = msg_send![event, isARepeat];
        let stroke = if !down { Stroke::Up } else if again.as_bool() { Stroke::Again } else { Stroke::Down };
        // AppKit's codes for the keys without a character are Slint's, but these.
        let text = match CStr::from_ptr(utf8).to_string_lossy().as_ref() {
            "\u{7f}" => "\u{8}".into(),    // Backspace
            "\u{f728}" => "\u{7f}".into(), // Delete
            "\r" | "\u{3}" => "\n".into(), // Return and Enter
            text => text.to_string(),
        };
        key(&s.shared, &s.ui, text, stroke)
    });
    if !taken {
        // SAFETY: NSView's own, which hands it to the DAW's window.
        unsafe {
            if down {
                msg_send![super(view, class!(NSView)), keyDown: event]
            } else {
                msg_send![super(view, class!(NSView)), keyUp: event]
            }
        }
    }
}

impl View {
    /// # Safety
    /// `parent` is a live NSView and this the main thread.
    pub unsafe fn new(parent: *mut c_void, size: (u32, u32), _: f64, shared: Arc<Shared>, ui: Sender<Task>) -> Result<View, String> {
        let class = class().ok_or("the editor's view has no class")?;
        let frame = Rect { size: Size { width: size.0.into(), height: size.1.into() }, ..Rect::default() };
        let view: *mut AnyObject = msg_send![class, alloc];
        let view: *mut AnyObject = msg_send![view, initWithFrame: frame];
        let state = Box::into_raw(Box::new(State { shared, ui, scale: Cell::new(1.), queued: Arc::default() }));
        let made = View { view, state }; // dropped by an error below
        if view.is_null() {
            return Err("the editor's view could not be made".into());
        }
        set_state(view, state);
        // Follow host container resizes (NSViewWidthSizable | NSViewHeightSizable, #1005).
        let _: () = msg_send![view, setAutoresizingMask: 2usize | 16usize];
        // Moves and exits, while the window is the one used, of all that shows of the view.
        let tracking: *mut AnyObject = msg_send![class!(NSTrackingArea), alloc];
        let tracking: *mut AnyObject = msg_send![tracking, initWithRect: frame, options: 0x1usize | 0x2 | 0x40 | 0x200, owner: view, userInfo: std::ptr::null::<AnyObject>()];
        let _: () = msg_send![view, addTrackingArea: tracking];
        let _: () = msg_send![tracking, release];
        let _: () = msg_send![parent.cast::<AnyObject>(), addSubview: view];
        Ok(made)
    }

    /// Shows what changed of the frame, called on the UI's thread, which ends before the view does.
    pub fn present(&self) -> Box<dyn Fn() + Send> {
        struct Main(*mut AnyObject);
        // SAFETY: only performSelectorOnMainThread is called on it elsewhere.
        unsafe impl Send for Main {}
        // SAFETY: the state is this view's own.
        let (view, queued) = (Main(self.view), unsafe { (*self.state).queued.clone() });
        Box::new(move || {
            let view = &view;
            if !queued.swap(true, SeqCst) {
                objc2::rc::autoreleasepool(|_| {
                    // SAFETY: the view is live, and `oscairnShow:` its method.
                    unsafe { let () = msg_send![view.0, performSelectorOnMainThread: sel!(oscairnShow:), withObject: std::ptr::null::<AnyObject>(), waitUntilDone: Bool::NO]; }
                });
            }
        })
    }

    pub fn resize(&self, width: u32, height: u32, _: f64) {
        // SAFETY: the view and its state are live.
        unsafe {
            let _: () = msg_send![self.view, setFrameSize: Size { width: width.into(), height: height.into() }];
            size_told(&*self.view, &*self.state);
        }
    }

    pub fn show(&self, visible: bool) {
        // SAFETY: the view is live.
        unsafe { msg_send![self.view, setHidden: Bool::new(!visible)] }
    }
}

/// # Safety
/// `view` is one of `class()`'s.
unsafe fn set_state(view: *mut AnyObject, state: *mut State) {
    if let Some(ivar) = (*view).class().instance_variable("state") {
        *ivar.load_ptr::<*mut c_void>(&*view) = state.cast();
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: made in `new`; AppKit may hold the NSView a little longer, which then does nothing.
        unsafe {
            if !self.view.is_null() {
                let _: () = msg_send![self.view, removeFromSuperview]; // resigns the focus, which it still tells
                set_state(self.view, std::ptr::null_mut());
                let _: () = msg_send![self.view, release];
            }
            drop(Box::from_raw(self.state));
        }
    }
}
