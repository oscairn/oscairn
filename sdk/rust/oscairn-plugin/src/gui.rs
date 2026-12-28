// SPDX-License-Identifier: MIT
//! A plugin's own editor in another host's window: CLAP's GUI extension (`clap.gui`, RFC 0048 step 9).
//!
//! The crate answers every `clap.gui` call and checks what the host sends; the plugin gives an [`Editor`], the toolkit
//! side, from [`crate::MainThread::editor`], and says in [`crate::Plugin::GUI`] how it can show. The editor is
//! embedded in the window the host gives (Cocoa on macOS, Win32 on Windows, X11 on Linux), or, where it cannot be,
//! floats in a window of its own: on a Linux desktop with no X server to embed into (Wayland without Xwayland), or in
//! a host that asks for a floating window. Every call is the host's main thread's (CLAP).

use std::ffi::{c_void, CStr};
use std::num::NonZeroU64;
use std::ptr::NonNull;

/// The largest width or height the crate passes on or reports, in pixels; a host's larger or zero size is refused.
pub const MAX_SIDE: u32 = 16384;

/// How a plugin's editor can show ([`crate::Plugin::GUI`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gui {
    /// In the host's window, through [`Editor::attach`].
    pub embedded: bool,
    /// In a window the editor opens itself, when shown.
    pub floating: bool,
}

impl Gui {
    /// No editor: `clap.gui` is not offered.
    pub const NONE: Gui = Gui { embedded: false, floating: false };
    /// Embedded where the system allows, floating where it does not.
    pub const ANY: Gui = Gui { embedded: true, floating: true };
}

/// The host's window an embedded editor goes into, never null.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parent {
    /// macOS: an `NSView*`.
    Cocoa(NonNull<c_void>),
    /// Windows: an `HWND`.
    Win32(NonNull<c_void>),
    /// Linux: an X11 window's id.
    X11(NonZeroU64),
}

/// How the editor may be resized, with [`Editor::hints`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hints {
    pub horizontal: bool,
    pub vertical: bool,
    /// Width to height, kept when resized; None: any.
    pub aspect: Option<(u32, u32)>,
    /// Width and height, inclusive; the crate keeps them within 1 to [`MAX_SIDE`].
    pub min: (u32, u32),
    pub max: (u32, u32),
}

/// A plugin's editor, made by [`crate::MainThread::editor`] for one `clap.gui` create and dropped at its destroy (or
/// the plugin's, if the host never calls it), which must close every window and process it opened. Called on the
/// host's main thread only, one call at a time; it should not call [`crate::Host`]'s GUI requests from inside one of
/// these calls (a host that answers them at once is then refused). A panic drops the editor: the host's later calls
/// fail until it creates another.
pub trait Editor {
    /// The current size in pixels.
    fn size(&self) -> (u32, u32);
    /// How it may be resized; None: a fixed size (the default).
    fn hints(&self) -> Option<Hints> {
        None
    }
    /// Resize to this size, already fitted to [`Editor::hints`]; false if it could not.
    fn set_size(&mut self, _width: u32, _height: u32) -> bool {
        false
    }
    /// The host's scale (2.0 is 200 %), on systems that do not give it in logical pixels; false to work it out alone.
    fn set_scale(&mut self, _scale: f64) -> bool {
        false
    }
    /// Embed into the host's window (an embedded editor only, at most once). Err with the reason, logged to the host.
    fn attach(&mut self, parent: Parent) -> Result<(), String>;
    /// Show or hide the editor; false if it could not.
    fn show(&mut self, visible: bool) -> bool;
    /// The host's title for a floating window.
    fn set_title(&mut self, _title: &str) {}
}

/// The window API this system embeds into.
pub(crate) const NATIVE: &CStr = if cfg!(target_os = "macos") {
    clap_sys::ext::gui::CLAP_WINDOW_API_COCOA
} else if cfg!(target_os = "windows") {
    clap_sys::ext::gui::CLAP_WINDOW_API_WIN32
} else {
    clap_sys::ext::gui::CLAP_WINDOW_API_X11
};

/// Whether the Linux desktop has the display variable `name` (an X server, or a Wayland compositor).
fn display(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// Whether the native API can be used now: always on macOS and Windows, with an X server on Linux.
fn native_here() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows")) || display("DISPLAY")
}

/// Whether `gui` can show with `api` (None: the host left it to the plugin, allowed for a floating window only).
pub(crate) fn supported(gui: Gui, api: Option<&CStr>, floating: bool) -> bool {
    let wayland = cfg!(not(any(target_os = "macos", target_os = "windows"))) && display("WAYLAND_DISPLAY");
    match (floating, api) {
        (false, Some(api)) => gui.embedded && api == NATIVE && native_here(),
        (false, None) => false,
        (true, None) => gui.floating && (native_here() || wayland),
        (true, Some(api)) => gui.floating && ((api == NATIVE && native_here()) || (wayland && api == clap_sys::ext::gui::CLAP_WINDOW_API_WAYLAND)),
    }
}

/// The API and mode the plugin would choose: embedded when it can be, else floating, else None.
pub(crate) fn preferred(gui: Gui) -> Option<(&'static CStr, bool)> {
    if supported(gui, Some(NATIVE), false) {
        Some((NATIVE, false))
    } else if supported(gui, Some(NATIVE), true) {
        Some((NATIVE, true))
    } else {
        supported(gui, None, true).then_some((clap_sys::ext::gui::CLAP_WINDOW_API_WAYLAND, true))
    }
}

/// The resize hints the crate reports: `hints` with its bounds within 1 to [`MAX_SIDE`] and min no more than max.
pub(crate) fn bounded(hints: Hints) -> Hints {
    let side = |v: u32| v.clamp(1, MAX_SIDE);
    let min = (side(hints.min.0), side(hints.min.1));
    let max = (side(hints.max.0).max(min.0), side(hints.max.1).max(min.1));
    Hints { aspect: hints.aspect.filter(|&(w, h)| w > 0 && h > 0), min, max, ..hints }
}

/// The size nearest `want` that `hints` allows, from the current size `now`: an axis that cannot resize keeps its
/// side, each side within the bounds, and the height follows the width where the aspect is kept.
pub(crate) fn fit(hints: Hints, now: (u32, u32), want: (u32, u32)) -> (u32, u32) {
    let h = bounded(hints);
    let mut w = if h.horizontal { want.0 } else { now.0 }.clamp(h.min.0, h.max.0);
    let mut ht = if h.vertical { want.1 } else { now.1 }.clamp(h.min.1, h.max.1);
    if let Some((aw, ah)) = h.aspect {
        let scale = |v: u32, num: u32, den: u32| {
            ((u64::from(v) * u64::from(num) + u64::from(den) / 2) / u64::from(den)).min(u64::from(MAX_SIDE)) as u32
        };
        let raw_ht = scale(w, ah, aw);
        ht = raw_ht.clamp(h.min.1, h.max.1);
        if ht != raw_ht {
            // Recompute width only when height hit a bound, then re-derive height so fit() is idempotent.
            w = scale(ht, aw, ah).clamp(h.min.0, h.max.0);
            ht = scale(w, ah, aw).clamp(h.min.1, h.max.1);
        }
    }
    (w, ht)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE: Hints = Hints { horizontal: true, vertical: true, aspect: None, min: (100, 50), max: (2000, 1000) };

    #[test]
    fn fit_keeps_bounds_axes_and_aspect() {
        assert_eq!(fit(FREE, (400, 300), (0, 0)), (100, 50));
        assert_eq!(fit(FREE, (400, 300), (u32::MAX, u32::MAX)), (2000, 1000));
        assert_eq!(fit(Hints { vertical: false, ..FREE }, (400, 300), (800, 900)), (800, 300));
        assert_eq!(fit(Hints { aspect: Some((2, 1)), ..FREE }, (400, 200), (800, 900)), (800, 400));
        // The height reaches its max first: the width follows it back.
        assert_eq!(fit(Hints { aspect: Some((1, 1)), ..FREE }, (400, 400), (1500, 1500)), (1000, 1000));
        // Non-exact aspect ratios (16:9) stay idempotent so gui_set_size accepts what gui_adjust_size returned.
        let wide = Hints { aspect: Some((16, 9)), min: (400, 225), max: (1600, 500), ..FREE };
        for want in [(1000, 562), (1200, 700), (640, 360), (401, 226)] {
            let adjusted = fit(wide, (800, 450), want);
            assert_eq!(fit(wide, (800, 450), adjusted), adjusted, "fit not idempotent for {want:?} -> {adjusted:?}");
        }
    }

    #[test]
    fn bounded_repairs_hostile_hints() {
        let bad = bounded(Hints { horizontal: true, vertical: true, aspect: Some((0, 3)), min: (0, 9000), max: (u32::MAX, 10) });
        assert_eq!(bad, Hints { horizontal: true, vertical: true, aspect: None, min: (1, 9000), max: (MAX_SIDE, 9000) });
        assert_eq!(fit(bad, (1, 1), (0, 0)), (1, 9000));
    }
}
