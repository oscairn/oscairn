// SPDX-License-Identifier: AGPL-3.0-or-later
//! The editor as CLAP's GUI extension (RFC 0047 step 12, #304), all on the host's main thread: Oscairn's UI (oscairn_ui's
//! embed.rs) in a window the host gives, one for each instance. Cocoa on macOS, Win32 on Windows and X11 on Linux, a Wayland
//! desktop's through its Xwayland; never floating.

use crate::{done, guard, instance, shell};
use clap_sys::ext::gui::*;
use clap_sys::plugin::clap_plugin;
use oscairn_ui::embed::Editor;
use std::ffi::{c_char, CStr};

const API: &CStr = if cfg!(target_os = "macos") {
    CLAP_WINDOW_API_COCOA
} else if cfg!(target_os = "windows") {
    CLAP_WINDOW_API_WIN32
} else {
    CLAP_WINDOW_API_X11
};

/// # Safety
/// `p` is the host's plugin, on its main thread, which alone reaches the editor, one call at a time.
unsafe fn with<R>(p: *const clap_plugin, f: impl FnOnce(&mut Editor) -> R) -> Option<R> {
    // SAFETY: the caller's.
    let editor = unsafe { (*shell(p).editor.get()).as_mut() }?;
    guard(None, || Some(f(editor))) // a panic is no editor's answer
}

unsafe extern "C" fn is_api_supported(_: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    // SAFETY: the host's NUL-ended name.
    !floating && !api.is_null() && unsafe { CStr::from_ptr(api) } == API
}
unsafe extern "C" fn get_preferred_api(_: *const clap_plugin, api: *mut *const c_char, floating: *mut bool) -> bool {
    if api.is_null() || floating.is_null() {
        return false;
    }
    // SAFETY: the host's two values to fill.
    unsafe {
        api.write(API.as_ptr());
        floating.write(false);
    }
    true
}
unsafe extern "C" fn create(p: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    done(|| {
        // SAFETY: the host's plugin and name, on its main thread.
        let (known, i, editor) = unsafe { (is_api_supported(p, api, floating), instance(p).ok_or("not initialized")?, &mut *shell(p).editor.get()) };
        if !known || editor.is_some() {
            return Err("one editor, embedded in the system's own window".into());
        }
        let status = i.status();
        let picked = status.load != oscairn_plugin_core::Load::None || !status.performance.id.is_empty();
        *editor = Some(Editor::new(i.editor_socket().to_owned(), picked).map_err(|e| format!("the editor: {e}"))?);
        Ok(())
    })
}
unsafe extern "C" fn destroy(p: *const clap_plugin) {
    done(|| {
        // SAFETY: as `with`.
        drop(unsafe { (*shell(p).editor.get()).take() });
        Ok(())
    });
}
unsafe extern "C" fn set_scale(p: *const clap_plugin, scale: f64) -> bool {
    // SAFETY: as `with`.
    unsafe { with(p, |e| e.set_scale(scale)) }.unwrap_or(false)
}
unsafe extern "C" fn get_size(p: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
    if width.is_null() || height.is_null() {
        return false;
    }
    // SAFETY: as `with`.
    let Some((w, h)) = (unsafe { with(p, |e| e.size()) }) else { return false };
    // SAFETY: the host's two numbers to fill.
    unsafe {
        width.write(w);
        height.write(h);
    }
    true
}
unsafe extern "C" fn can_resize(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn get_resize_hints(_: *const clap_plugin, hints: *mut clap_gui_resize_hints) -> bool {
    let any = clap_gui_resize_hints { can_resize_horizontally: true, can_resize_vertically: true, preserve_aspect_ratio: false, aspect_ratio_width: 1, aspect_ratio_height: 1 };
    if hints.is_null() {
        return false;
    }
    // SAFETY: the host's struct to fill.
    unsafe { hints.write(any) };
    true
}
unsafe extern "C" fn adjust_size(p: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
    if width.is_null() || height.is_null() {
        return false;
    }
    // SAFETY: as `with`; the host's two numbers, read and filled.
    unsafe {
        let Some((w, h)) = with(p, |e| e.fitting((*width, *height))) else { return false };
        width.write(w);
        height.write(h);
    }
    true
}
unsafe extern "C" fn set_size(p: *const clap_plugin, width: u32, height: u32) -> bool {
    // SAFETY: as `with`.
    unsafe { with(p, |e| e.resize(width, height)) }.unwrap_or(false)
}
unsafe extern "C" fn set_parent(p: *const clap_plugin, window: *const clap_window) -> bool {
    done(|| {
        // SAFETY: the host's window, of the API it names.
        let window = unsafe { window.as_ref() }.ok_or("no window")?;
        // SAFETY: as above.
        if !unsafe { is_api_supported(p, window.api, false) } {
            return Err("a window of another system".into());
        }
        // SAFETY: as `with`; every handle of the union is a pointer's size, an X11 window's number too.
        unsafe { with(p, |e| e.attach(window.specific.ptr)) }.ok_or("no editor")?
    })
}
unsafe extern "C" fn set_transient(_: *const clap_plugin, _: *const clap_window) -> bool {
    false // a floating window's
}
unsafe extern "C" fn suggest_title(_: *const clap_plugin, _: *const c_char) {}
unsafe extern "C" fn show(p: *const clap_plugin) -> bool {
    // SAFETY: as `with`.
    unsafe { with(p, |e| e.show(true)) }.is_some()
}
unsafe extern "C" fn hide(p: *const clap_plugin) -> bool {
    // SAFETY: as `with`.
    unsafe { with(p, |e| e.show(false)) }.is_some()
}

pub static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(is_api_supported),
    get_preferred_api: Some(get_preferred_api),
    create: Some(create),
    destroy: Some(destroy),
    set_scale: Some(set_scale),
    get_size: Some(get_size),
    can_resize: Some(can_resize),
    get_resize_hints: Some(get_resize_hints),
    adjust_size: Some(adjust_size),
    set_size: Some(set_size),
    set_parent: Some(set_parent),
    set_transient: Some(set_transient),
    suggest_title: Some(suggest_title),
    show: Some(show),
    hide: Some(hide),
};
