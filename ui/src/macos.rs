//! macOS: the app's own Quit (Command-Q, the app menu's, the Dock's, `tell application "Oscairn" to quit`) is the quit question
//! like the window's close box. winit's default Quit ends the process at once, with no question and the engine this program
//! started left running; the delegate winit makes has no `applicationShouldTerminate:`, so one is added to its class that cancels
//! the termination and asks (shell.rs); the UI ends itself, and its engine with it, once the question is answered.

use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{class, msg_send, sel};

/// What the system's terminate gets back: `NSTerminateCancel` while the UI is there to ask and end itself, else `NSTerminateNow`.
pub fn terminate_reply(ui_is_up: bool) -> usize {
    if ui_is_up {
        0
    } else {
        1
    }
}

extern "C" fn should_terminate(_this: &AnyObject, _cmd: Sel, _app: &AnyObject) -> usize {
    let up = crate::shell::started();
    if up {
        crate::shell::quit_requested();
    }
    terminate_reply(up)
}

extern "C" fn open_settings(_this: &AnyObject, _cmd: Sel, _sender: *mut AnyObject) {
    // From the event loop, not inside AppKit's menu handling: the window is made there.
    let _ = slint::invoke_from_event_loop(|| {
        // Single-window mode: Settings is a screen in the one window.
        if !crate::windows::open_app("oscairn.settings") {
            crate::shell::go_in(0, crate::shell::Screen::Settings);
        }
    });
}

extern "C" fn open_window(_this: &AnyObject, _cmd: Sel, sender: *mut AnyObject) {
    // SAFETY: the sender is the menu item whose action this is.
    let tag: isize = if sender.is_null() { -1 } else { unsafe { msg_send![sender, tag] } };
    let _ = slint::invoke_from_event_loop(move || {
        match WINDOW_MENU.get(tag as usize) {
            Some((_, None)) => {
                crate::windows::front_home();
            }
            Some((_, Some(app))) => {
                crate::windows::open_app(app);
            }
            None => {}
        }
    });
}

extern "C" fn edit_history(_this: &AnyObject, _cmd: Sel, sender: *mut AnyObject) {
    // SAFETY: the sender is the menu item whose action this is.
    let tag: isize = if sender.is_null() { return } else { unsafe { msg_send![sender, tag] } };
    let _ = slint::invoke_from_event_loop(move || crate::windows::history(tag == 1));
}

/// AppKit asks as a menu opens or its key is pressed: Undo and Redo are dimmed where the window in front does not offer them.
extern "C" fn validate_item(_this: &AnyObject, _cmd: Sel, item: *mut AnyObject) -> Bool {
    if item.is_null() {
        return Bool::NO;
    }
    // SAFETY: the item is the menu item asked about.
    let (action, tag): (Option<Sel>, isize) = unsafe { (msg_send![item, action], msg_send![item, tag]) };
    Bool::new(action != Some(sel!(editHistory:)) || crate::windows::offers_history(tag == 1))
}

/// The Edit menu, after the app's: Undo and Redo of the window in front.
unsafe fn add_edit_menu(delegate: *mut AnyObject, main: *mut AnyObject) -> bool {
    if !add_action(delegate, sel!(editHistory:), edit_history) {
        return false;
    }
    let validate: unsafe extern "C" fn() = std::mem::transmute(validate_item as extern "C" fn(&AnyObject, Sel, *mut AnyObject) -> Bool);
    objc2::ffi::class_addMethod((*delegate).class() as *const _ as *mut _, sel!(validateMenuItem:).as_ptr(), Some(validate), c"B@:@".as_ptr());
    let menu: *mut AnyObject = msg_send![class!(NSMenu), alloc];
    let menu: *mut AnyObject = msg_send![menu, initWithTitle: ns_string(c"Edit")];
    // (A capital letter is the key with Shift.)
    for (tag, title, key) in [(0isize, c"Undo", c"z"), (1, c"Redo", c"Z")] {
        let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let item: *mut AnyObject = msg_send![item, initWithTitle: ns_string(title), action: sel!(editHistory:), keyEquivalent: ns_string(key)];
        let _: () = msg_send![item, setTarget: delegate];
        let _: () = msg_send![item, setTag: tag];
        let _: () = msg_send![menu, addItem: item];
        release(item);
    }
    let holder: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
    let holder: *mut AnyObject = msg_send![holder, initWithTitle: ns_string(c"Edit"), action: None::<Sel>, keyEquivalent: ns_string(c"")];
    let _: () = msg_send![holder, setSubmenu: menu];
    let _: () = msg_send![main, insertItem: holder, atIndex: 1isize];
    release(holder);
    release(menu);
    true
}

/// The Window menu's items in multi-window mode: Home's window and each app's (Settings is the app menu's).
const WINDOW_MENU: [(&std::ffi::CStr, Option<&str>); 5] =
    [(c"Home", None), (c"Performance", Some("oscairn.performance")), (c"Library", Some("oscairn.library")), (c"Setlist", Some("oscairn.setlist")), (c"Recordings", Some("oscairn.recordings"))];

/// Adds an action of `imp`'s to the delegate's class; false if it could not be added and is not there.
unsafe fn add_action(delegate: *mut AnyObject, sel: Sel, imp: extern "C" fn(&AnyObject, Sel, *mut AnyObject)) -> bool {
    let class = (*delegate).class();
    let imp: unsafe extern "C" fn() = std::mem::transmute(imp);
    objc2::ffi::class_addMethod(class as *const _ as *mut _, sel.as_ptr(), Some(imp), c"v@:@".as_ptr()) || class.responds_to(sel)
}

/// Gives up what `alloc` made ours, once what it was added to holds it.
unsafe fn release(object: *mut AnyObject) {
    let _: () = msg_send![object, release];
}

unsafe fn ns_string(text: &std::ffi::CStr) -> *mut AnyObject {
    msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()]
}

/// Multi-window mode: a Window menu (AppKit's own, which lists the open windows too) with Close (the window's close box: an app's
/// window hides, Home's asks the quit question), Minimize and each window to open or bring forward.
unsafe fn add_window_menu(app: *mut AnyObject, delegate: *mut AnyObject, main: *mut AnyObject) -> bool {
    if !add_action(delegate, sel!(openWindow:), open_window) {
        return false;
    }
    let menu: *mut AnyObject = msg_send![class!(NSMenu), alloc];
    let menu: *mut AnyObject = msg_send![menu, initWithTitle: ns_string(c"Window")];
    let close: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
    let close: *mut AnyObject = msg_send![close, initWithTitle: ns_string(c"Close"), action: sel!(performClose:), keyEquivalent: ns_string(c"w")];
    let _: () = msg_send![menu, addItem: close];
    release(close);
    let minimize: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
    let minimize: *mut AnyObject = msg_send![minimize, initWithTitle: ns_string(c"Minimize"), action: sel!(performMiniaturize:), keyEquivalent: ns_string(c"m")];
    let _: () = msg_send![menu, addItem: minimize];
    release(minimize);
    let separator: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
    let _: () = msg_send![menu, addItem: separator];
    for (i, (title, _)) in WINDOW_MENU.iter().enumerate() {
        let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let item: *mut AnyObject = msg_send![item, initWithTitle: ns_string(title), action: sel!(openWindow:), keyEquivalent: ns_string(c"")];
        let _: () = msg_send![item, setTarget: delegate];
        let _: () = msg_send![item, setTag: i as isize];
        let _: () = msg_send![menu, addItem: item];
        release(item);
    }
    let holder: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
    let holder: *mut AnyObject = msg_send![holder, initWithTitle: ns_string(c"Window"), action: None::<Sel>, keyEquivalent: ns_string(c"")];
    let _: () = msg_send![holder, setSubmenu: menu];
    let _: () = msg_send![main, addItem: holder];
    let _: () = msg_send![app, setWindowsMenu: menu];
    release(holder);
    release(menu);
    true
}

/// The app menu's "Settings…" (Command-comma), after About and its separator: the Settings window; the Edit menu
/// (`add_edit_menu`); in multi-window mode also the Window menu (`add_window_menu`). The delegate the winit
/// event loop made takes the action; false until the menu and the delegate are there. Slint makes a default menu bar for each
/// window and puts it up as the window takes the focus, so this is done again then (windows.rs `follow_window`); a menu bar
/// that has the items is left as it is.
pub fn install_menu() -> bool {
    // SAFETY: AppKit's shared application, its main menu and delegate on the main thread (a Slint timer's); the method added has
    // the signature of an action, `void (id, SEL, id)`; the title and key are autoreleased NSStrings AppKit copies.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let (delegate, menu): (*mut AnyObject, *mut AnyObject) = (msg_send![app, delegate], msg_send![app, mainMenu]);
        if delegate.is_null() || menu.is_null() {
            return false;
        }
        let app_item: *mut AnyObject = msg_send![menu, itemAtIndex: 0isize];
        let app_menu: *mut AnyObject = if app_item.is_null() { std::ptr::null_mut() } else { msg_send![app_item, submenu] };
        let count: isize = if app_menu.is_null() { 0 } else { msg_send![app_menu, numberOfItems] };
        if count < 2 {
            return false;
        }
        let class = (*delegate).class();
        let imp: unsafe extern "C" fn() = std::mem::transmute(open_settings as extern "C" fn(&AnyObject, Sel, *mut AnyObject));
        if !objc2::ffi::class_addMethod(class as *const _ as *mut _, sel!(openSettings:).as_ptr(), Some(imp), c"v@:@".as_ptr())
            && !class.responds_to(sel!(openSettings:))
        {
            return false;
        }
        let there: isize = msg_send![app_menu, indexOfItemWithTarget: delegate, andAction: sel!(openSettings:)];
        if there >= 0 {
            return true;
        }
        let title: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"Settings…".as_ptr()];
        let key: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c",".as_ptr()];
        let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let item: *mut AnyObject = msg_send![item, initWithTitle: title, action: sel!(openSettings:), keyEquivalent: key];
        let _: () = msg_send![item, setTarget: delegate];
        let separator: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
        // Command is the key equivalent's default modifier.
        let _: () = msg_send![app_menu, insertItem: item, atIndex: 2isize];
        let _: () = msg_send![app_menu, insertItem: separator, atIndex: 3isize];
        release(item);
        add_edit_menu(delegate, menu);
        if crate::windows::multi() {
            add_window_menu(app, delegate, menu);
        }
        true
    }
}

/// Adds the hook to the application's delegate (it exists once the event loop runs); false if there is none yet.
pub fn install() -> bool {
    // SAFETY: AppKit's shared application and its delegate on the main thread (a Slint timer's); the method added has the
    // signature `applicationShouldTerminate:` has, `NSUInteger (id, SEL, id)`.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let delegate: *mut AnyObject = msg_send![app, delegate];
        if delegate.is_null() {
            return false;
        }
        let class = (*delegate).class();
        let imp: unsafe extern "C" fn() = std::mem::transmute(should_terminate as extern "C" fn(&AnyObject, Sel, &AnyObject) -> usize);
        objc2::ffi::class_addMethod(class as *const _ as *mut _, sel!(applicationShouldTerminate:).as_ptr(), Some(imp), c"Q@:@".as_ptr())
            || (*delegate).class().responds_to(sel!(applicationShouldTerminate:))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminate_is_canceled_only_while_the_ui_can_ask() {
        assert_eq!(terminate_reply(true), 0, "NSTerminateCancel: the question is asked, the UI ends itself after it");
        assert_eq!(terminate_reply(false), 1, "NSTerminateNow: with no UI to ask, the process must not be kept alive");
    }
}
