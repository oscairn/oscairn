//! macOS: the app's own Quit (Command-Q, the app menu's, the Dock's, `tell application "Oscairn" to quit`) is the quit question
//! like the window's close box. winit's default Quit ends the process at once, with no question and the engine this program
//! started left running; the delegate winit makes has no `applicationShouldTerminate:`, so one is added to its class that cancels
//! the termination and asks (shell.rs); the UI ends itself, and its engine with it, once the question is answered.

use objc2::runtime::{AnyObject, Sel};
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
        crate::settings_window::open();
    });
}

/// The app menu's "Settings…" (Command-comma), after About and its separator: the Settings window. The delegate the winit
/// event loop made takes the action; false until the menu and the delegate are there.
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
        let title: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"Settings…".as_ptr()];
        let key: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c",".as_ptr()];
        let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let item: *mut AnyObject = msg_send![item, initWithTitle: title, action: sel!(openSettings:), keyEquivalent: key];
        let _: () = msg_send![item, setTarget: delegate];
        let separator: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
        // Command is the key equivalent's default modifier.
        let _: () = msg_send![app_menu, insertItem: item, atIndex: 2isize];
        let _: () = msg_send![app_menu, insertItem: separator, atIndex: 3isize];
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
    fn terminate_is_cancelled_only_while_the_ui_can_ask() {
        assert_eq!(terminate_reply(true), 0, "NSTerminateCancel: the question is asked, the UI ends itself after it");
        assert_eq!(terminate_reply(false), 1, "NSTerminateNow: with no UI to ask, the process must not be kept alive");
    }
}
