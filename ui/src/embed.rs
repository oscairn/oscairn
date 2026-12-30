// SPDX-License-Identifier: AGPL-3.0-or-later
//! The UI inside another program's window (RFC 0047 step 12, #304): the DAW plugin's editor. `Editor` is that program's
//! handle, all on its main thread. The screens run on a thread of the editor's own, drawn by Slint's software renderer into
//! a picture (`Frame`) that the system's view shows: a child of the window the program gives, one for each system (mac.rs,
//! win.rs, x11.rs). So nothing the UI does holds up the program, and since the UI keeps its state per thread, every
//! instance of the plugin has its own.
//!
//! The UI is a client of the engine's control socket as everywhere; the plugin serves one for its Session.
//!
//! A Wayland desktop shows this through its Xwayland: CLAP embeds no Wayland windows (clap/ext/gui.h).

#[cfg_attr(target_os = "macos", path = "embed/mac.rs")]
#[cfg_attr(windows, path = "embed/win.rs")]
#[cfg_attr(not(any(target_os = "macos", windows)), path = "embed/x11.rs")]
mod view;

#[cfg(test)]
mod tests;

use crate::profile::Profile;
use crate::shell::{self, Screen};
use crate::Shell;
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, TargetPixel};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The size an editor opens at, in design units.
const FIRST: (f64, f64) = (1280., 720.);
/// A view's longest side in pixels.
const MOST: u32 = 8192;
/// No more frames than 60 a second.
const FRAME: Duration = Duration::from_millis(16);

/// Whether sizes and places are in design units, the system scaling them (macOS), and not in pixels.
pub const LOGICAL_SIZES: bool = cfg!(target_os = "macos");

/// A pixel as every system here takes it: 0x00RRGGBB.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(transparent)]
struct Pixel(u32);
impl TargetPixel for Pixel {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let left = u32::from(u8::MAX - color.alpha);
        let one = |shift: u32, add: u8| (((self.0 >> shift & 0xff) * left / 255 + u32::from(add)).min(255)) << shift;
        self.0 = one(16, color.red) | one(8, color.green) | one(0, color.blue);
    }
    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Pixel(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b))
    }
}

/// Pixels from the left and the top: x, y, width, height.
type Area = (u32, u32, u32, u32);

/// The picture shown, and what of it changed since the view last took it.
#[derive(Default)]
struct Frame {
    pixels: Vec<Pixel>,
    width: u32,
    height: u32,
    changed: Option<Area>,
}
impl Frame {
    fn change(&mut self, (x, y, w, h): Area) {
        let (left, top, right, bottom) = self.changed.map_or((x, y, x + w, y + h), |(a, b, c, d)| (a.min(x), b.min(y), (a + c).max(x + w), (b + d).max(y + h)));
        self.changed = Some((left, top, right - left, bottom - top));
    }
    /// The rows of an area, cut to the picture, and the area they are.
    fn rows(&self, (x, y, w, h): Area) -> (Area, impl Iterator<Item = &[Pixel]>) {
        let (x, y) = (x.min(self.width), y.min(self.height));
        let (w, h) = (w.min(self.width - x), h.min(self.height - y));
        let rows = self.pixels.chunks_exact(self.width.max(1) as usize).skip(y as usize).take(h as usize);
        ((x, y, w, h), rows.filter_map(move |row| row.get(x as usize..(x + w) as usize)))
    }
}

/// What the UI's thread and the view share.
#[derive(Default)]
struct Shared {
    frame: Mutex<Frame>,
    visible: AtomicBool,
    /// The UI takes text now: a name or a search is typed, or the keys play.
    typing: AtomicBool,
    /// Keys accepted on Down that have not yet been released, so Up always reaches Slint even if `typing` turns false.
    held_keys: Mutex<Vec<String>>,
}
impl Shared {
    fn frame(&self) -> MutexGuard<'_, Frame> {
        self.frame.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The UI's thread's side.
struct Inside {
    window: Rc<MinimalSoftwareWindow>,
    scale: f32,
    /// Shows what changed of the frame; from when there is a view.
    present: Option<Box<dyn Fn() + Send>>,
    stopping: bool,
}
/// Something for the UI's thread to do.
type Task = Box<dyn FnOnce(&mut Inside) + Send>;

enum Pointer {
    Down(PointerEventButton),
    Up(PointerEventButton),
    Move,
    /// In design units.
    Scroll(f32, f32),
    Exit,
}
/// The pointer, at this pixel of the view.
fn pointer(ui: &Sender<Task>, what: Pointer, x: f64, y: f64) {
    let _ = ui.send(Box::new(move |i| {
        let position = LogicalPosition::new(x as f32 / i.scale, y as f32 / i.scale);
        i.event(match what {
            Pointer::Down(button) => WindowEvent::PointerPressed { position, button },
            Pointer::Up(button) => WindowEvent::PointerReleased { position, button },
            Pointer::Move => WindowEvent::PointerMoved { position },
            Pointer::Scroll(delta_x, delta_y) => WindowEvent::PointerScrolled { position, delta_x, delta_y },
            Pointer::Exit => WindowEvent::PointerExited,
        });
    }));
}

enum Stroke {
    Down,
    /// Held down.
    Again,
    Up,
}
/// A key by Slint's text for it, where the UI takes it; false for one that is the DAW's: the space bar that starts it, its
/// own shortcuts. The keys that move through lists are the UI's, and all of them while text is typed. A key accepted on
/// Down is always accepted on Up so Slint never keeps a key or note stuck if `typing` turns false while it is held.
fn key(shared: &Shared, ui: &Sender<Task>, text: String, stroke: Stroke) -> bool {
    if text.is_empty() {
        return false;
    }
    let is = |k: Key| text == String::from(char::from(k));
    let mut held = shared.held_keys.lock().unwrap_or_else(PoisonError::into_inner);
    let was_held = match stroke {
        Stroke::Down => false,
        Stroke::Again => held.iter().any(|k| k == &text),
        Stroke::Up => {
            if let Some(i) = held.iter().position(|k| k == &text) {
                held.swap_remove(i);
                true
            } else {
                false
            }
        }
    };
    let ours = was_held || shared.typing.load(Relaxed) || crate::nav::from_key(&text).is_some() || is(Key::Tab) || is(Key::Backtab);
    if ours && matches!(stroke, Stroke::Down) && held.len() < 64 && !held.iter().any(|k| k == &text) {
        held.push(text.clone());
    }
    drop(held);
    if ours {
        let _ = ui.send(Box::new(move |i| {
            let text = text.into();
            i.event(match stroke {
                Stroke::Down => WindowEvent::KeyPressed { text },
                Stroke::Again => WindowEvent::KeyPressRepeated { text },
                Stroke::Up => WindowEvent::KeyReleased { text },
            });
        }));
    }
    ours
}

/// The keys come to the view, or no longer.
fn focus(ui: &Sender<Task>, on: bool) {
    let _ = ui.send(Box::new(move |i| i.event(WindowEvent::WindowActiveChanged(on))));
}

/// The view's size in pixels, and how many a design unit has.
fn tell_size(ui: &Sender<Task>, width: u32, height: u32, scale: f64) {
    let _ = ui.send(Box::new(move |i| {
        i.scale = scale as f32;
        i.event(WindowEvent::ScaleFactorChanged { scale_factor: scale as f32 });
        i.window.set_size(PhysicalSize::new(width.clamp(1, MOST), height.clamp(1, MOST)));
    }));
}

/// What was shown is gone (another window was over it): all of the frame again.
#[cfg(not(any(target_os = "macos", windows)))]
fn show_again(shared: &Shared, ui: &Sender<Task>) {
    let mut frame = shared.frame();
    let all = (0, 0, frame.width, frame.height);
    frame.change(all);
    drop(frame);
    let _ = ui.send(Box::new(|i| i.show()));
}

/// The editor of one plugin instance, for its DAW's main thread. Dropping it takes its view out of the window and ends its
/// thread, before it returns.
pub struct Editor {
    shared: Arc<Shared>,
    ui: Sender<Task>,
    thread: Option<std::thread::JoinHandle<()>>,
    view: Option<view::View>,
    size: (u32, u32),
    scale: f64,
    /// True only when the host explicitly called `show(false)`; AUv2 via clap-wrapper calls `set_parent` without `show` (#1005).
    explicitly_hidden: bool,
}

impl Editor {
    /// The UI for the engine at `socket`, on the open Performance, or, where none is `picked` yet, on the Library.
    pub fn new(socket: PathBuf, picked: bool) -> std::io::Result<Editor> {
        #[cfg(unix)]
        stay_loaded();
        #[cfg(feature = "widgets")]
        crate::widgets::set_checker(checker_beside(module_file()));
        // + Add and + Plugin scan beside the plugin's binary, not the DAW's.
        if let Some(folder) = module_file().and_then(|f| std::fs::canonicalize(f).ok()).and_then(|f| f.parent().map(std::path::Path::to_path_buf)) {
            crate::scan::set_base(folder);
        }
        let shared = Arc::new(Shared::default());
        let (ui, tasks) = channel::<Task>();
        let (theirs, to_ui) = (shared.clone(), ui.clone());
        let thread = std::thread::Builder::new()
            .name("oscairn editor".into())
            .stack_size(8 << 20) // a main thread's, which the UI has elsewhere
            .spawn(move || {
                // A panic ends this editor, not the DAW.
                match catch_unwind(AssertUnwindSafe(|| run(&tasks, to_ui, &theirs, socket, picked))) {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => eprintln!("oscairn: the editor: {e}"),
                    Err(_) => eprintln!("oscairn: the editor ended by a panic"),
                }
            })?;
        let scale = view::scale();
        let mut editor = Editor { shared, ui, thread: Some(thread), view: None, size: (0, 0), scale, explicitly_hidden: false };
        editor.resize(editor.units(FIRST.0), editor.units(FIRST.1));
        Ok(editor)
    }

    /// Design units in the system's sizes.
    fn units(&self, n: f64) -> u32 {
        (if LOGICAL_SIZES { n } else { n * self.scale }).round() as u32
    }

    /// The DAW's scale (2: 200%); false where the system scales by itself. The size keeps what it shows, so it changes
    /// until there is a view, whose size is the DAW's.
    pub fn set_scale(&mut self, scale: f64) -> bool {
        if LOGICAL_SIZES || !(0.25..=8.).contains(&scale) {
            return false;
        }
        let by = scale / self.scale;
        let (w, h) = self.size;
        let (w, h) = if self.view.is_none() {
            (((f64::from(w) * by).round() as u32).clamp(1, MOST), ((f64::from(h) * by).round() as u32).clamp(1, MOST))
        } else {
            (w, h)
        };
        self.scale = scale;
        self.resize(w, h);
        true
    }

    /// The size, in the system's own: points on macOS, else pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The nearest size every screen fits.
    pub fn fitting(&self, (w, h): (u32, u32)) -> (u32, u32) {
        let least = crate::windows::LEAST;
        (w.clamp(self.units(least.0.into()), MOST), h.clamp(self.units(least.1.into()), MOST))
    }

    /// Takes the size, a smaller one than fits too: its screens are then cut. False for no size at all, or one too large.
    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        if !(1..=MOST).contains(&width) || !(1..=MOST).contains(&height) {
            return false;
        }
        self.size = (width, height);
        match &self.view {
            Some(view) => view.resize(width, height, self.scale),
            None => tell_size(&self.ui, width, height, self.scale),
        }
        true
    }

    /// Puts the UI in the DAW's window, once: an NSView, an HWND or an X11 window's ID.
    ///
    /// # Safety
    /// `parent` is such a window, live, and this its thread.
    pub unsafe fn attach(&mut self, parent: *mut c_void) -> Result<(), String> {
        if parent.is_null() || self.view.is_some() {
            return Err("the editor takes one window".into());
        }
        // SAFETY: the caller's.
        let view = unsafe { view::View::new(parent, self.size, self.scale, self.shared.clone(), self.ui.clone()) }?;
        // AUv2 via clap-wrapper calls set_parent without calling gui->show (#1005): attaching to a host window
        // makes the view visible unless the host explicitly called show(false) beforehand. Store BEFORE `ui.send`
        // so the channel synchronizes-with edge guarantees the UI thread sees `visible == true` on wakeup.
        if !self.explicitly_hidden {
            self.shared.visible.store(true, Relaxed);
        }
        let present = view.present();
        let _ = self.ui.send(Box::new(move |i| {
            i.present = Some(present);
            i.show(); // what was drawn before
        }));
        view.show(self.shared.visible.load(Relaxed));
        self.view = Some(view);
        Ok(())
    }

    pub fn show(&mut self, visible: bool) {
        self.explicitly_hidden = !visible;
        self.shared.visible.store(visible, Relaxed);
        if let Some(view) = &self.view {
            view.show(visible);
        }
        let _ = self.ui.send(Box::new(|_| {})); // draws what waited
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // Its thread first, which shows its frames in the view.
        let _ = self.ui.send(Box::new(|i| i.stopping = true));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.view = None;
    }
}

/// The file of the module this code is in (the plugin's binary in a DAW), as the loader names it.
#[cfg(unix)]
fn module() -> Option<std::ffi::CString> {
    // SAFETY: a function's own address; the name dladdr gives is the loaded module's, and lives as long.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        (libc::dladdr(module as *const c_void, &mut info) != 0 && !info.dli_fname.is_null()).then(|| std::ffi::CStr::from_ptr(info.dli_fname).to_owned())
    }
}

/// This module stays in the process once an editor was open: a thread the UI started and left (a plugin scan) runs its code
/// to the end, past the editor's.
#[cfg(unix)]
fn stay_loaded() {
    if let Some(file) = module() {
        // SAFETY: the loaded module's own name.
        unsafe { libc::dlopen(file.as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD | libc::RTLD_NODELETE) };
    }
}

/// The widget checker that ships beside the plugin's binary `module` (tools/release-daw-plugins.sh), if it is there. The
/// install check must never run the DAW, which is this process's program.
#[cfg(feature = "widgets")]
fn checker_beside(module: Option<PathBuf>) -> Option<PathBuf> {
    Some(std::fs::canonicalize(module?).ok()?.parent()?.join(CHECKER)).filter(|c| c.is_file())
}

/// This module's file, for `checker_beside` and the plugin scan.
fn module_file() -> Option<PathBuf> {
    #[cfg(unix)]
    return module().map(|f| PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(f.as_bytes())));
    #[cfg(not(unix))]
    None // shortcut: no checker on Windows, so its widgets show their fallbacks; find the DLL's path when the plugin is built there (RFC 0041)
}

/// The DAW plugin's widget checker (hosts/plugin-clap/rust/src/bin/widget_check.rs).
#[cfg(feature = "widgets")]
const CHECKER: &str = "oscairn-widget-check";

/// Slint's platform on an editor's thread: its one window, a buffer.
struct Embedded(Rc<MinimalSoftwareWindow>);
impl Platform for Embedded {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

/// A computer's profile, with the apps the plugin has: no Setlists or Recordings, and the DAW's audio device.
fn profile() -> Profile {
    let apps = ["oscairn.performance", "oscairn.library"].map(String::from).to_vec();
    let mut profile = Profile::default();
    (profile.id, profile.apps) = ("daw-plugin".into(), apps);
    (profile.audio_fixed, profile.on_screen_keyboard, profile.embedded) = (true, true, true);
    profile
}

impl Inside {
    fn event(&self, event: WindowEvent) {
        self.window.window().dispatch_event(event);
    }

    fn show(&self) {
        if let Some(present) = &self.present {
            present();
        }
    }

    /// Draws what changed, and shows it.
    fn draw(&self, pixels: &mut Vec<Pixel>, shared: &Shared) {
        let size = self.window.size();
        let all = size.width as usize * size.height as usize;
        if all == 0 {
            return;
        }
        if pixels.len() != all {
            *pixels = vec![Pixel::default(); all];
            self.window.request_redraw();
        }
        let mut drawn = None;
        self.window.draw_if_needed(|renderer| {
            let region = renderer.render(pixels, size.width as usize);
            let (at, size) = (region.bounding_box_origin(), region.bounding_box_size());
            drawn = Some((at.x.max(0) as u32, at.y.max(0) as u32, size.width, size.height));
        });
        let Some(area @ (x, y, w, h)) = drawn.filter(|a| a.2 > 0 && a.3 > 0) else { return };
        let mut frame = shared.frame();
        if (frame.width, frame.height) != (size.width, size.height) {
            *frame = Frame { pixels: pixels.clone(), width: size.width, height: size.height, changed: Some((0, 0, size.width, size.height)) };
        } else {
            let row = size.width as usize;
            for (to, from) in frame.pixels.chunks_exact_mut(row).zip(pixels.chunks_exact(row)).skip(y as usize).take(h as usize) {
                let span = x as usize..((x + w) as usize).min(row);
                to[span.clone()].copy_from_slice(&from[span]);
            }
            frame.change(area);
        }
        drop(frame);
        self.show();
    }
}

/// The editor's thread, until it is told to stop.
fn run(tasks: &Receiver<Task>, to_ui: Sender<Task>, shared: &Shared, socket: PathBuf, picked: bool) -> Result<(), String> {
    let jobs = to_ui.clone();
    shell::runs_by(move |job| _ = jobs.send(Box::new(move |_| job())));
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(Embedded(window.clone()))).map_err(|e| e.to_string())?;
    let profile = profile();
    let ui = Shell::new().map_err(|e| e.to_string())?;
    let watch = crate::windows::themed(&ui, &profile);
    let post = move |event| _ = to_ui.send(Box::new(move |_| shell::dispatch_in(0, event)));
    shell::start(0, &ui, socket, &profile, post).map_err(|e| e.to_string())?;
    shell::go_in(0, if picked { Screen::Play } else { Screen::Library });
    ui.show().map_err(|e| e.to_string())?;
    let mut inside = Inside { window, scale: 1., present: None, stopping: false };
    inside.event(WindowEvent::WindowActiveChanged(true));

    let (mut pixels, mut last, mut waiting) = (Vec::new(), None::<Instant>, true);
    while !inside.stopping {
        let due = last.map_or(Duration::ZERO, |l| FRAME.saturating_sub(l.elapsed()));
        let timer = slint::platform::duration_until_next_timer_update().unwrap_or(Duration::from_secs(3600));
        let visible = shared.visible.load(Relaxed);
        let next = if waiting || (visible && ui.window().has_active_animations()) { due } else { timer };
        match tasks.recv_timeout(next) {
            Ok(task) => {
                task(&mut inside);
                // Those waiting too, before a frame; not without end, where they come faster than they go.
                for task in tasks.try_iter().take(1000) {
                    task(&mut inside);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        slint::platform::update_timers_and_animations();
        shared.typing.store(shell::typing(0), Relaxed);
        waiting = true;
        if last.is_none_or(|l| l.elapsed() >= FRAME) {
            if shared.visible.load(Relaxed) {
                inside.draw(&mut pixels, shared);
            }
            (last, waiting) = (Some(Instant::now()), false);
        }
    }

    // All that is Slint's goes here, not as the thread's own storage does.
    drop(inside);
    shell::stop(0);
    drop(watch);
    let _ = ui.hide();
    Ok(())
}
