// SPDX-License-Identifier: AGPL-3.0-or-later
//! The editor's X11 window (embed.rs), on a connection of its own: its events are read on a thread, so the DAW's event loop
//! has no part in it.

use super::{focus, key, pointer, show_again, tell_size, Pointer, Shared, Stroke, Task};
use slint::platform::{Key, PointerEventButton};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// What one request carries of a picture, under every server's limit.
const CHUNK: usize = 200_000;

pub struct View {
    x: Arc<RustConnection>,
    window: Window,
    ui: Sender<Task>,
    shared: Arc<Shared>,
    depth: u8,
    reader: Option<std::thread::JoinHandle<()>>,
}

/// X11 has none that all agree on: the DAW says its own (CLAP's set_scale).
pub fn scale() -> f64 {
    1.
}

/// The first keysyms of each key: plain, and with Shift.
type Keys = (u8, Vec<[u32; 2]>);

/// Slint's text for a key. AltGr's and a second layout's characters are not here.
/// shortcut: the core keymap's first two levels, go to XKB when names are typed on such a layout.
fn text((first, keys): &Keys, code: u8, state: KeyButMask) -> Option<char> {
    let [plain, shifted] = *keys.get(usize::from(code.checked_sub(*first)?))?;
    let shift = state.contains(KeyButMask::SHIFT);
    let sym = if shift && shifted != 0 { shifted } else { plain };
    let special = match sym {
        0xff08 => Key::Backspace,
        0xff09 if shift => Key::Backtab,
        0xff09 => Key::Tab,
        0xfe20 => Key::Backtab,
        0xff0d | 0xff8d => Key::Return,
        0xff1b => Key::Escape,
        0xffff => Key::Delete,
        0xff50 | 0xff95 => Key::Home,
        0xff51 | 0xff96 => Key::LeftArrow,
        0xff52 | 0xff97 => Key::UpArrow,
        0xff53 | 0xff98 => Key::RightArrow,
        0xff54 | 0xff99 => Key::DownArrow,
        0xff55 | 0xff9a => Key::PageUp,
        0xff56 | 0xff9b => Key::PageDown,
        0xff57 | 0xff9c => Key::End,
        // Latin-1 is itself, and the rest of Unicode is marked.
        0x20..=0x7e | 0xa0..=0xff | 0x0100_0100..=0x0110_ffff => {
            let c = char::from_u32(sym & 0x00ff_ffff)?;
            let one = |mut cases: std::char::ToUppercase| cases.next().filter(|_| cases.next().is_none());
            return Some(if !shift && state.contains(KeyButMask::LOCK) { one(c.to_uppercase()).unwrap_or(c) } else { c });
        }
        _ => return None,
    };
    Some(special.into())
}

fn keymap(x: &RustConnection) -> Option<Keys> {
    let setup = x.setup();
    let map = x.get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1).ok()?.reply().ok()?;
    let one = |k: &[u32]| [k.first().copied().unwrap_or(0), k.get(1).copied().unwrap_or(0)];
    Some((setup.min_keycode, map.keysyms.chunks(map.keysyms_per_keycode.max(1).into()).map(one).collect()))
}

/// The window's events, until it is gone.
fn read(x: &RustConnection, window: Window, parent: Window, shared: &Shared, ui: &Sender<Task>) {
    let mut keys = keymap(x).unwrap_or_default();
    let mut held = HashMap::<u8, char>::new();
    let mut next = None;
    while let Some(event) = next.take().or_else(|| x.wait_for_event().ok()) {
        let at = |what, x: i16, y: i16| pointer(ui, what, x.into(), y.into());
        match event {
            Event::DestroyNotify(e) if e.window == window => return,
            Event::Expose(e) if e.count == 0 => show_again(shared, ui),
            Event::MotionNotify(e) => at(Pointer::Move, e.event_x, e.event_y),
            // A drag goes on outside the window.
            Event::LeaveNotify(e) if !e.state.intersects(KeyButMask::BUTTON1 | KeyButMask::BUTTON3) => at(Pointer::Exit, e.event_x, e.event_y),
            Event::ButtonPress(e) => match e.detail {
                1 | 3 => {
                    let _ = x.set_input_focus(InputFocus::PARENT, window, e.time);
                    let _ = x.flush();
                    at(Pointer::Down(if e.detail == 1 { PointerEventButton::Left } else { PointerEventButton::Right }), e.event_x, e.event_y);
                }
                // The wheel, a line of 60 design units at a time.
                4 => at(Pointer::Scroll(0., 60.), e.event_x, e.event_y),
                5 => at(Pointer::Scroll(0., -60.), e.event_x, e.event_y),
                6 => at(Pointer::Scroll(60., 0.), e.event_x, e.event_y),
                7 => at(Pointer::Scroll(-60., 0.), e.event_x, e.event_y),
                _ => {}
            },
            Event::ButtonRelease(e) if e.detail == 1 || e.detail == 3 => {
                at(Pointer::Up(if e.detail == 1 { PointerEventButton::Left } else { PointerEventButton::Right }), e.event_x, e.event_y);
            }
            Event::FocusIn(_) => focus(ui, true),
            Event::FocusOut(_) => focus(ui, false),
            Event::MappingNotify(_) => keys = keymap(x).unwrap_or(keys),
            Event::KeyPress(e) => {
                let c = text(&keys, e.detail, e.state).filter(|_| !e.state.intersects(KeyButMask::CONTROL | KeyButMask::MOD1 | KeyButMask::MOD4));
                let stroke = if held.contains_key(&e.detail) { Stroke::Again } else { Stroke::Down };
                if c.is_some_and(|c| key(shared, ui, c.into(), stroke)) {
                    held.extend(c.map(|c| (e.detail, c)));
                } else {
                    let _ = x.send_event(true, parent, EventMask::KEY_PRESS, KeyPressEvent { event: parent, ..e });
                    let _ = x.flush();
                }
            }
            Event::KeyRelease(e) => {
                // A key held down comes as releases, each with a press at the same time.
                next = x.poll_for_event().ok().flatten();
                if matches!(&next, Some(Event::KeyPress(p)) if p.detail == e.detail && p.time == e.time) {
                    continue;
                }
                match held.remove(&e.detail) {
                    Some(c) => _ = key(shared, ui, c.into(), Stroke::Up),
                    None => {
                        let _ = x.send_event(true, parent, EventMask::KEY_RELEASE, KeyReleaseEvent { event: parent, ..e });
                        let _ = x.flush();
                    }
                }
            }
            _ => {}
        }
    }
}

impl View {
    /// # Safety
    /// None is needed here: a window that is not one is refused.
    pub unsafe fn new(parent: *mut c_void, (width, height): (u32, u32), scale: f64, shared: Arc<Shared>, ui: Sender<Task>) -> Result<View, String> {
        let failed = |e: &dyn std::fmt::Display| format!("the editor's X11 window: {e}");
        let parent = Window::try_from(parent as usize).map_err(|e| failed(&e))?;
        let (x, screen) = x11rb::connect(None).map_err(|e| failed(&e))?;
        let setup = x.setup();
        // The parent's screen; its own visual may have an alpha channel, so the display's plain one is asked for.
        let root = x.get_geometry(parent).map_err(|e| failed(&e))?.reply().map_err(|e| failed(&e))?.root;
        let screen = setup.roots.iter().find(|r| r.root == root).or(setup.roots.get(screen)).ok_or_else(|| failed(&"no screen"))?;
        let (depth, visual) = (screen.root_depth, screen.root_visual);
        let masks = screen.allowed_depths.iter().flat_map(|d| &d.visuals).find(|v| v.visual_id == visual).map(|v| (v.red_mask, v.green_mask, v.blue_mask));
        let words = setup.pixmap_formats.iter().any(|f| f.depth == depth && f.bits_per_pixel == 32) && setup.image_byte_order == ImageOrder::LSB_FIRST;
        if !words || masks != Some((0xff_0000, 0xff00, 0xff)) {
            return Err(failed(&"the display has no 24-bit color"));
        }
        let (window, colors) = (x.generate_id().map_err(|e| failed(&e))?, x.generate_id().map_err(|e| failed(&e))?);
        x.create_colormap(ColormapAlloc::NONE, colors, root, visual).map_err(|e| failed(&e))?;
        let events = EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::LEAVE_WINDOW | EventMask::KEY_PRESS | EventMask::KEY_RELEASE | EventMask::FOCUS_CHANGE;
        // (A border and a color map of its own: the parent's do not fit where its depth is another.)
        let with = CreateWindowAux::new().event_mask(events).colormap(colors).border_pixel(0).bit_gravity(Gravity::NORTH_WEST);
        x.create_window(depth, window, parent, 0, 0, width as u16, height as u16, 0, WindowClass::INPUT_OUTPUT, visual, &with).map_err(|e| failed(&e))?.check().map_err(|e| failed(&e))?;
        // Some hosts wait for this word that a window embeds (the XEmbed protocol's version 0, mapped by itself).
        if let Ok(Ok(info)) = x.intern_atom(false, b"_XEMBED_INFO").map(|a| a.reply()) {
            let _ = x.change_property32(PropMode::REPLACE, window, info.atom, info.atom, &[0, 0]);
        }
        x.flush().map_err(|e| failed(&e))?;
        tell_size(&ui, width, height, scale);
        let x = Arc::new(x);
        let mut made = View { x: x.clone(), window, ui: ui.clone(), shared: shared.clone(), depth, reader: None }; // dropped by an error below
        let reader = std::thread::Builder::new().name("oscairn editor X11".into()).spawn(move || read(&x, window, parent, &shared, &ui));
        made.reader = Some(reader.map_err(|e| failed(&e))?);
        Ok(made)
    }

    /// Shows what changed of the frame, called on the UI's thread, which ends before the view does.
    pub fn present(&self) -> Box<dyn Fn() + Send> {
        let (x, window, depth, shared) = (self.x.clone(), self.window, self.depth, self.shared.clone());
        let gc = x.generate_id().ok().filter(|gc| x.create_gc(*gc, window, &CreateGCAux::new().graphics_exposures(0)).is_ok());
        Box::new(move || {
            let Some(gc) = gc else { return };
            let ((left, top, w, h), bytes) = {
                let mut frame = shared.frame();
                let Some(changed) = frame.changed.take() else { return };
                let (area, rows) = frame.rows(changed);
                (area, rows.flatten().flat_map(|p| p.0.to_le_bytes()).collect::<Vec<u8>>())
            };
            let row = w.max(1) as usize * 4;
            let rows = (CHUNK / row).max(1);
            for (i, part) in bytes.chunks(rows * row).enumerate().take(h as usize) {
                let y = top as usize + i * rows;
                // A window that is gone refuses it, which `read` passes over.
                let _ = x.put_image(ImageFormat::Z_PIXMAP, window, gc, w as u16, (part.len() / row) as u16, left as i16, y as i16, 0, depth, part);
            }
            let _ = x.flush();
        })
    }

    pub fn resize(&self, width: u32, height: u32, scale: f64) {
        // Checked, so done when the DAW, on a connection of its own, looks.
        let _ = self.x.configure_window(self.window, &ConfigureWindowAux::new().width(width).height(height)).map(|c| c.check());
        tell_size(&self.ui, width, height, scale);
    }

    pub fn show(&self, visible: bool) {
        // Checked, as in `resize`.
        let asked = if visible { self.x.map_window(self.window) } else { self.x.unmap_window(self.window) };
        let _ = asked.map(|c| c.check());
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // Its end ends the reader; the DAW may have destroyed it with its own window, and the reader ended then.
        let _ = self.x.destroy_window(self.window);
        let _ = self.x.flush();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
