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
