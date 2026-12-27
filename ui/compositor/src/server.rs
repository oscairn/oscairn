// SPDX-License-Identifier: AGPL-3.0-or-later
//! The compositor: Oscairn's UI over the whole picture, and the app in front, if any, below its top bar. Clients draw
//! into shared memory, or on the GPU (linux-dmabuf) when the compositor draws there too; a frame copies what changed into
//! the back buffer, or draws it all on the GPU, and flips. Anything a client sends is hostile.

use crate::control;
use crate::paint::{self, Damage, Rect};
use crate::screen::Screen;
use smithay::backend::input::{ButtonState, KeyState};
use smithay::input::keyboard::{FilterResult, XkbConfig};
use smithay::input::pointer::{ButtonEvent, CursorImageStatus, MotionEvent as PointerMotion};
use smithay::input::touch::{DownEvent, MotionEvent as TouchMotion, UpEvent};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_callback::WlCallback, wl_seat::WlSeat, wl_surface::WlSurface};
use smithay::reexports::wayland_server::{Client, Display, DisplayHandle, ListeningSocket, Resource};
use smithay::utils::{Logical, Point, Serial, Transform, SERIAL_COUNTER};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{self, BufferAssignment, CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::shell::xdg::{PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData};
use smithay::wayland::shm::{with_buffer_contents, ShmHandler, ShmState};
use smithay::{delegate_compositor, delegate_output, delegate_seat, delegate_shm, delegate_xdg_shell};
#[cfg(feature = "gpu")]
use smithay::wayland::dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The UI's surface; an app's have the numbers after it.
const UI: u32 = 0;
/// Surfaces of apps, and connections, at once: more than a device's memory holds apps, few enough to list.
const MOST: usize = 32;
/// Frame callbacks kept for one surface: a client asks for one a frame, and a hidden one's wait until it is shown.
const MOST_CALLBACKS: usize = 32;
/// The Super key of a computer keyboard: from the app in front back to the UI.
const KEY_LEFTMETA: u32 = 125;

#[derive(Default)]
struct ClientState {
    compositor: CompositorClientState,
    /// The connection made for oscairn-ui before it started: no other client can be taken for it.
    ui: bool,
    /// It has come to the front by itself, with its first picture.
    came: AtomicBool,
}
impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

/// A client's toplevel surface.
struct Window {
    id: u32,
    top: ToplevelSurface,
    /// The process at the other end of its connection, 0: unknown.
    pid: i32,
    /// The picture it last committed, held until the next: any part of it may have to be painted again.
    buffer: Option<WlBuffer>,
    /// Frame callbacks to answer once the picture they came with has been shown.
    callbacks: Vec<WlCallback>,
}

pub struct Server {
    display: DisplayHandle,
    compositor: CompositorState,
    xdg: XdgShellState,
    shm: ShmState,
    seats: SeatState<Server>,
    seat: Seat<Server>,
    pub screen: Screen,
    windows: Vec<Window>,
    /// The app shown below the bar, else UI.
    front: u32,
    /// The Super key's press brought the UI back: its release is the compositor's too.
    meta_taken: bool,
    last_id: u32,
    /// The height of the UI's top bar, in pixels, as the UI says.
    bar: i32,
    damage: Damage,
    /// What the buffer not shown has missed: the damage of the frame before.
    behind: Damage,
    /// The callbacks of the frame being flipped to.
    in_flight: Vec<WlCallback>,
    /// The least time between two frames, and when the next may start.
    every: Duration,
    next: Instant,
    pointer: Option<(i32, i32)>,
    control: Option<UnixDatagram>,
    told: Vec<u8>,
    start: Instant,
    /// A client that was ended while its picture was painted.
    ended: Option<ClientId>,
    /// Since when the UI has had a surface, and whether a picture of its has been shown.
    since: Option<Instant>,
    shown: bool,
    /// Clients' GPU buffers, offered only when the compositor draws on the GPU.
    #[cfg(feature = "gpu")]
    dmabuf: DmabufState,
}

impl BufferHandler for Server {
    fn buffer_destroyed(&mut self, buffer: &WlBuffer) {
        for w in &mut self.windows {
            w.buffer.take_if(|b| b == buffer);
        }
    }
}

#[cfg(feature = "gpu")]
impl DmabufHandler for Server {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf
    }

    /// A client's buffer is taken only if the GPU can read it.
    fn dmabuf_imported(&mut self, _: &DmabufGlobal, dmabuf: smithay::backend::allocator::dmabuf::Dmabuf, notifier: ImportNotifier) {
        use smithay::backend::renderer::ImportDma;
        match self.screen.gpu().map(|(gpu, _)| gpu.renderer.import_dmabuf(&dmabuf, None)) {
            Some(Ok(_)) => drop(notifier.successful::<Server>()),
            _ => notifier.failed(),
        }
    }
}
#[cfg(feature = "gpu")]
smithay::delegate_dmabuf!(Server);

impl ShmHandler for Server {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl OutputHandler for Server {}

impl SeatHandler for Server {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }
    fn cursor_image(&mut self, _: &Seat<Self>, _: CursorImageStatus) {}
}

impl XdgShellHandler for Server {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg
    }

    fn new_toplevel(&mut self, top: ToplevelSurface) {
        let client = top.wl_surface().client();
        let ui = client.as_ref().is_some_and(|c| c.get_data::<ClientState>().is_some_and(|d| d.ui));
        let pid = client.and_then(|c| c.get_credentials(&self.display).ok()).map_or(0, |c| c.pid);
        let id = if ui { UI } else { self.last_id.wrapping_add(1).max(1) };
        // The UI has one window; an app over the count gets none (its surface is told to close and never configured).
        if self.windows.iter().any(|w| w.id == id) || self.windows.len() > MOST {
            return top.send_close();
        }
        if ui {
            self.since = Some(Instant::now());
        } else {
            self.last_id = id;
        }
        self.windows.push(Window { id, top, pid, buffer: None, callbacks: vec![] });
    }

    fn toplevel_destroyed(&mut self, top: ToplevelSurface) {
        let Some(at) = self.windows.iter().position(|w| w.top == top) else { return };
        let gone = self.windows.remove(at);
        if gone.id == self.front {
            self.show(UI);
        }
    }

    // shortcut: no popups (a toolkit's menus and tooltips in windows of their own): dismissed as they open, until the
    // plugin UIs of RFC 0048 need them (#390).
    fn new_popup(&mut self, popup: PopupSurface, _: PositionerState) {
        popup.send_popup_done();
    }
    fn grab(&mut self, _: PopupSurface, _: WlSeat, _: Serial) {}
    fn reposition_request(&mut self, _: PopupSurface, _: PositionerState, _: u32) {}
}

impl CompositorHandler for Server {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Every client is inserted with one (`Server::connect`).
        &client.get_data::<ClientState>().expect("a client of this compositor").compositor
    }

    // shortcut: subsurfaces are not drawn, and a buffer scale is taken as 1 (the only one offered); Slint and SDL use
    // neither here.
    fn commit(&mut self, surface: &WlSurface) {
        let Some(w) = self.windows.iter_mut().find(|w| w.top.wl_surface() == surface) else {
            // Never drawn, so its callbacks would stay for good.
            let over = compositor::with_states(surface, |s| over(&mut s.cached_state.get::<SurfaceAttributes>().current().frame_callbacks));
            return self.answer(over);
        };
        let id = w.id;
        if !w.top.is_initial_configure_sent() {
            return self.configure(id); // xdg-shell: the first commit asks for a size
        }
        let (buffer, damage, callbacks) = compositor::with_states(surface, |s| {
            let mut state = s.cached_state.get::<SurfaceAttributes>();
            let now = state.current();
            (now.buffer.take(), std::mem::take(&mut now.damage), std::mem::take(&mut now.frame_callbacks))
        });
        w.callbacks.extend(callbacks);
        let over = over(&mut w.callbacks);
        let had = w.buffer.is_some();
        match buffer {
            // A client drawing before it was told a size: a protocol error, which ends it.
            Some(BufferAssignment::NewBuffer(_)) if !w.top.ensure_configured() => return,
            Some(BufferAssignment::NewBuffer(b)) => {
                if let Some(old) = w.buffer.replace(b) {
                    old.release();
                }
            }
            Some(BufferAssignment::Removed) => {
                if let Some(old) = w.buffer.take() {
                    old.release();
                }
            }
            None => {}
        }
        let has = w.buffer.is_some();
        self.answer(over);
        if had != has {
            // An app comes to the front as its first picture arrives, and leaves with its last.
            if had && id == self.front {
                self.show(UI);
            } else if !had && id != UI {
                if self.may_come(surface) {
                    self.show(id);
                }
            } else if !had && self.front == UI {
                self.focus();
            }
            return self.damage_all();
        }
        let place = self.place(id);
        if id != UI && id != self.front {
            return;
        }
        for d in damage {
            // At scale 1 a buffer's and a surface's coordinates are the same.
            let r = match d {
                compositor::Damage::Buffer(r) => Rect::new(r.loc.x, r.loc.y, r.size.w, r.size.h),
                compositor::Damage::Surface(r) => Rect::new(r.loc.x, r.loc.y, r.size.w, r.size.h),
            };
            self.damage.add(r.moved(place.x, place.y), if id == UI { self.ui_seen() } else { place });
        }
    }
}

delegate_compositor!(Server);
delegate_shm!(Server);
delegate_xdg_shell!(Server);
delegate_seat!(Server);
delegate_output!(Server);

/// The oldest callbacks past MOST_CALLBACKS, to be answered now: one let go unanswered would keep its object.
fn over(callbacks: &mut Vec<WlCallback>) -> Vec<WlCallback> {
    let over = callbacks.len().saturating_sub(MOST_CALLBACKS);
    callbacks.drain(..over).collect()
}

impl Server {
    pub fn new(display: &Display<Server>, #[cfg_attr(not(feature = "gpu"), allow(unused_mut))] mut screen: Screen, control: Option<UnixDatagram>) -> Server {
        let dh = display.handle();
        #[cfg(feature = "gpu")]
        let dmabuf = {
            use smithay::backend::renderer::ImportDma;
            let mut state = DmabufState::new();
            let formats = screen.gpu().map(|(gpu, _)| gpu.renderer.dmabuf_formats());
            // Version 4, whose feedback names the device: Mesa's EGL on Wayland opens it from there.
            let feedback = screen.device().zip(formats).and_then(|(device, formats)| DmabufFeedbackBuilder::new(device, formats).build().ok());
            if let Some(feedback) = feedback {
                state.create_global_with_default_feedback::<Server>(&dh, &feedback);
            }
            state
        };
        let mut seats = SeatState::new();
        let mut seat = seats.new_wl_seat(&dh, "seat0");
        seat.add_pointer();
        seat.add_touch();
        // Repeats as a held key does in a text field; without a keymap (XKB_CONFIG_ROOT) touch still works.
        if let Err(e) = seat.add_keyboard(XkbConfig::default(), 400, 25) {
            eprintln!("oscairn-compositor: no keyboard: {e}");
        }
        let picture = screen.picture();
        let mode = Mode { size: (picture.w, picture.h).into(), refresh: 60_000 };
        let output = Output::new("panel".into(), PhysicalProperties { size: (0, 0).into(), subpixel: Subpixel::Unknown, make: "Oscairn".into(), model: "panel".into() });
        output.create_global::<Server>(&dh);
        output.change_current_state(Some(mode), Some(Transform::Normal), None, Some((0, 0).into()));
        output.set_preferred(mode);
        let now = Instant::now();
        Server {
            compositor: CompositorState::new::<Server>(&dh),
            xdg: XdgShellState::new::<Server>(&dh),
            shm: ShmState::new::<Server>(&dh, []),
            display: dh,
            seats,
            seat,
            screen,
            windows: vec![],
            front: UI,
            meta_taken: false,
            last_id: UI,
            bar: 0,
            damage: Damage::default(),
            behind: Damage::default(),
            in_flight: vec![],
            every: Duration::ZERO,
            next: now,
            pointer: None,
            control,
            told: vec![],
            start: now,
            ended: None,
            since: None,
            shown: false,
            #[cfg(feature = "gpu")]
            dmabuf,
        }
    }

    /// Takes a client's connection; `ui`: the one made for oscairn-ui.
    pub fn connect(&mut self, stream: UnixStream, ui: bool) -> std::io::Result<()> {
        self.display.insert_client(stream, Arc::new(ClientState { ui, ..ClientState::default() })).map(|_| ())
    }

    fn window(&self, id: u32) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    /// Where a window is in the picture: the UI's is all of it, an app's all below the bar.
    fn place(&self, id: u32) -> Rect {
        let all = self.screen.picture();
        let bar = if id == UI { 0 } else { self.bar.clamp(0, all.h - 1) };
        Rect::new(0, bar, all.w, all.h - bar)
    }

    /// The part of the UI that no app covers.
    fn ui_seen(&self) -> Rect {
        let all = self.screen.picture();
        if self.front == UI { all } else { Rect { h: self.place(self.front).y, ..all } }
    }

    fn damage_all(&mut self) {
        let all = self.screen.picture();
        self.damage = Damage::default();
        self.damage.add(all, all);
    }

    /// Tells a window its size and whether it is in front. Full screen, so no toolkit draws a frame round itself.
    fn configure(&self, id: u32) {
        let (place, front) = (self.place(id), self.front == id);
        let Some(w) = self.window(id) else { return };
        w.top.with_pending_state(|s| {
            s.size = Some((place.w, place.h).into());
            s.states.set(xdg_toplevel::State::Fullscreen);
            if front {
                s.states.set(xdg_toplevel::State::Activated);
            } else {
                s.states.unset(xdg_toplevel::State::Activated);
            }
        });
        if w.top.is_initial_configure_sent() {
            w.top.send_pending_configure();
        } else {
            w.top.send_configure();
        }
    }

    /// Brings an app's window to the front (UI: none, the UI alone). One that has drawn nothing stays where it is.
    pub fn show(&mut self, id: u32) {
        if id != UI && self.window(id).is_none_or(|w| w.buffer.is_none()) || id == self.front {
            return;
        }
        let before = std::mem::replace(&mut self.front, id);
        self.configure(before);
        self.configure(id);
        self.focus();
        self.damage_all();
    }

    /// Whether a window with its first picture may take the front by itself: a client's first may, and any of the client that
    /// is in front already. Another waits until the UI asks for it, or an app would take the screen whenever it likes.
    /// shortcut: a program that connects again counts as a new client, until the UI says which app it opened (#158).
    fn may_come(&self, surface: &WlSurface) -> bool {
        let Some(client) = surface.client() else { return false };
        let first = client.get_data::<ClientState>().is_some_and(|d| !d.came.swap(true, Ordering::Relaxed));
        first || self.front != UI && self.window(self.front).and_then(|w| w.top.wl_surface().client()).is_some_and(|c| c.id() == client.id())
    }

    /// Gives the keyboard to the window in front.
    fn focus(&mut self) {
        let focus = self.window(self.front).map(|w| w.top.wl_surface().clone());
        if let Some(k) = self.seat.get_keyboard() {
            k.set_focus(self, focus, SERIAL_COUNTER.next_serial());
        }
    }

    /// Tells the UI what is in front and the apps there are, when that changed.
    fn tell(&mut self) {
        let Some(control) = &self.control else { return };
        let apps: Vec<(u32, String, i32)> = self
            .windows
            .iter()
            .filter(|w| w.id != UI && w.buffer.is_some())
            .map(|w| {
                let title = compositor::with_states(w.top.wl_surface(), |s| {
                    let data = s.data_map.get::<XdgToplevelSurfaceData>()?;
                    data.lock().unwrap_or_else(|e| e.into_inner()).title.clone()
                });
                (w.id, control::title(title.as_deref().unwrap_or_default()), w.pid)
            })
            .collect();
        let message = control::apps(self.front, &apps);
        if message == self.told {
            return;
        }
        // Not taken (the UI is behind by a whole socket's worth): said again at the next `turn`.
        if control.send(&message).is_ok() {
            self.told = message;
        }
    }

    /// What the UI asks, over its own socket.
    fn asked(&mut self) {
        let mut message = [0; 1024];
        while let Some(Ok(n)) = self.control.as_ref().map(|c| c.recv(&mut message)) {
            if n == 0 {
                break;
            }
            let asked = control::read(&message[..n]);
            if let Some(bar) = asked.bar.filter(|&b| b != self.bar) {
                self.bar = bar;
                let apps: Vec<u32> = self.windows.iter().map(|w| w.id).filter(|&id| id != UI).collect();
                apps.into_iter().for_each(|id| self.configure(id));
                self.damage_all();
            }
            if let Some(fps) = asked.fps {
                // Less 2 ms, so a frame lands on every n-th refresh, as ui/vendor/README.md's cap.
                self.every = Duration::from_secs(1).checked_div(fps).unwrap_or_default().saturating_sub(Duration::from_millis(2));
            }
            if let Some(id) = asked.front {
                self.show(id);
            }
            if let Some(code) = asked.key.filter(|_| self.front != UI) {
                self.key(code, true);
                self.key(code, false);
            }
        }
    }

    fn millis(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    /// The window at a point of the picture, and where its corner is.
    fn at(&self, x: f64, y: f64) -> Option<(WlSurface, Point<f64, Logical>)> {
        let id = if self.place(self.front).holds(x, y) { self.front } else { UI };
        let place = self.place(id);
        self.window(id).map(|w| (w.top.wl_surface().clone(), (place.x as f64, place.y as f64).into()))
    }

    /// A press on the top bar while an app is in front: the UI comes back whole, as what the bar opens is drawn below it.
    fn pressed_at(&mut self, x: f64, y: f64) {
        if !self.place(self.front).holds(x, y) {
            self.show(UI);
        }
    }

    pub fn touch_down(&mut self, slot: Option<u32>, x: f64, y: f64) {
        self.hide_pointer();
        self.pressed_at(x, y);
        let Some(touch) = self.seat.get_touch() else { return };
        let event = DownEvent { slot: slot.into(), location: (x, y).into(), serial: SERIAL_COUNTER.next_serial(), time: self.millis() };
        touch.down(self, self.at(x, y), &event);
    }

    pub fn touch_move(&mut self, slot: Option<u32>, x: f64, y: f64) {
        let Some(touch) = self.seat.get_touch() else { return };
        // A finger stays with the surface it came down on (the seat's default grab).
        touch.motion(self, self.at(x, y), &TouchMotion { slot: slot.into(), location: (x, y).into(), time: self.millis() });
    }

    pub fn touch_up(&mut self, slot: Option<u32>) {
        let Some(touch) = self.seat.get_touch() else { return };
        touch.up(self, &UpEvent { slot: slot.into(), serial: SERIAL_COUNTER.next_serial(), time: self.millis() });
    }

    pub fn touch_frame(&mut self) {
        if let Some(touch) = self.seat.get_touch() {
            touch.frame(self);
        }
    }

    pub fn touch_cancel(&mut self) {
        if let Some(touch) = self.seat.get_touch() {
            touch.cancel(self);
        }
    }

    fn hide_pointer(&mut self) {
        if let Some((x, y)) = self.pointer.take() {
            self.damage.add(paint::pointer_rect(x, y), self.screen.picture());
        }
    }

    /// Where the pointer is; in the picture's middle before it first moves.
    pub fn pointer(&self) -> (f64, f64) {
        let all = self.screen.picture();
        let (x, y) = self.pointer.unwrap_or((all.w / 2, all.h / 2));
        (x as f64, y as f64)
    }

    pub fn pointer_to(&mut self, x: f64, y: f64) {
        let all = self.screen.picture();
        let (x, y) = (x.clamp(0., (all.w - 1) as f64), y.clamp(0., (all.h - 1) as f64));
        self.hide_pointer();
        self.pointer = Some((x as i32, y as i32));
        self.damage.add(paint::pointer_rect(x as i32, y as i32), all);
        let Some(pointer) = self.seat.get_pointer() else { return };
        let event = PointerMotion { location: (x, y).into(), serial: SERIAL_COUNTER.next_serial(), time: self.millis() };
        pointer.motion(self, self.at(x, y), &event);
        pointer.frame(self);
    }

    pub fn button(&mut self, button: u32, down: bool) {
        let (x, y) = self.pointer();
        if down {
            self.pressed_at(x, y);
            self.pointer_to(x, y); // the window under it may be another now
        }
        let Some(pointer) = self.seat.get_pointer() else { return };
        let state = if down { ButtonState::Pressed } else { ButtonState::Released };
        pointer.button(self, &ButtonEvent { button, state, serial: SERIAL_COUNTER.next_serial(), time: self.millis() });
        pointer.frame(self);
    }

    /// A key by its evdev code, for the window in front.
    pub fn key(&mut self, code: u32, down: bool) {
        if code == KEY_LEFTMETA && (self.front != UI || (!down && self.meta_taken)) {
            self.meta_taken = down;
            if down {
                self.show(UI);
            }
            return;
        }
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        let state = if down { KeyState::Pressed } else { KeyState::Released };
        // evdev's codes are 8 below xkb's.
        keyboard.input::<(), _>(self, (code.min(767) + 8).into(), state, SERIAL_COUNTER.next_serial(), self.millis(), |_, _, _| FilterResult::Forward);
    }

    /// The callbacks of the windows in sight: a hidden app's wait, so it draws nothing until it is shown.
    fn callbacks(&mut self) -> Vec<WlCallback> {
        let front = self.front;
        self.windows.iter_mut().filter(|w| w.id == UI || w.id == front).flat_map(|w| std::mem::take(&mut w.callbacks)).collect()
    }

    fn answer(&self, callbacks: Vec<WlCallback>) {
        let now = self.millis();
        callbacks.into_iter().for_each(|c| c.done(now));
    }

    /// How long the UI has had a surface with nothing shown yet.
    pub fn blank(&self) -> Duration {
        self.since.filter(|_| !self.shown).map_or(Duration::ZERO, |s| s.elapsed())
    }

    /// How long until there is something to do that no event says; None: nothing.
    fn wait(&self) -> Option<Duration> {
        // Before the UI's first picture the display keeps what it shows (the splash).
        if !self.shown && self.window(UI).is_none_or(|w| w.buffer.is_none()) {
            return None;
        }
        let due = !self.damage.is_empty() || self.windows.iter().any(|w| (w.id == UI || w.id == self.front) && !w.callbacks.is_empty());
        (due && !self.screen.flipping).then(|| self.next.saturating_duration_since(Instant::now()))
    }

    /// Paints and shows what changed, when the display is ready for it and it is time.
    fn draw(&mut self) -> std::io::Result<()> {
        if self.wait() != Some(Duration::ZERO) {
            return Ok(());
        }
        self.next = Instant::now() + self.every;
        let callbacks = self.callbacks();
        if self.damage.is_empty() {
            // No flip paces a client that asks for frames and draws nothing: about a refresh does.
            self.next += Duration::from_millis(16).saturating_sub(self.every);
            self.answer(callbacks);
            return Ok(());
        }
        #[cfg(feature = "gpu")]
        if self.screen.gpu().is_some() {
            self.damage = Damage::default();
            self.draw_gpu()?;
            self.in_flight = callbacks;
            return self.screen.flip();
        }
        let damage = std::mem::take(&mut self.damage);
        let behind = std::mem::replace(&mut self.behind, damage.clone());
        let rects: Vec<Rect> = damage.rects().iter().chain(behind.rects()).copied().collect();
        self.paint(UI, self.ui_seen(), &rects);
        if self.front != UI {
            self.paint(self.front, self.place(self.front), &rects);
        }
        if let Some((x, y)) = self.pointer {
            if let Some(panel) = self.screen.back().filter(|_| rects.iter().any(|r| r.meet(paint::pointer_rect(x, y)).is_some())) {
                paint::paint_pointer(panel, x, y);
            }
        }
        self.in_flight = callbacks;
        self.screen.flip()
    }

    /// Paints the parts of `rects` that window `id` fills, `seen` being where it is in sight; black where it has drawn nothing.
    fn paint(&mut self, id: u32, seen: Rect, rects: &[Rect]) {
        let place = self.place(id);
        let rects: Vec<Rect> = rects.iter().filter_map(|r| r.meet(seen)).collect();
        if rects.is_empty() {
            return;
        }
        let buffer = self.window(id).and_then(|w| w.buffer.clone());
        let Some(panel) = self.screen.back() else { return };
        // An error: the memory was not there, and Smithay ends the client.
        let drawn = buffer.as_ref().map(|b| {
            with_buffer_contents(b, |memory, len, d| {
                // Only the two formats of 32 bits that every client may use are offered, both with the color in the same place.
                let (w, h, stride, offset) = (d.width.max(0) as usize, d.height.max(0) as usize, d.stride.max(0) as usize, d.offset.max(0) as usize);
                let fits = w > 0 && h > 0 && w.checked_mul(4).is_some_and(|n| n <= stride) && stride.checked_mul(h).and_then(|n| n.checked_add(offset)).is_some_and(|n| n <= len);
                let picture = if fits { Rect::new(place.x, place.y, d.width, d.height) } else { Rect::new(0, 0, 0, 0) };
                let (left, top) = (place.x as usize, place.y as usize);
                for r in &rects {
                    let drawn = r.meet(picture);
                    if drawn != Some(*r) {
                        panel.paint(*r, |_, _| 0);
                    }
                    if let Some(drawn) = drawn {
                        panel.paint(drawn, |x, y| {
                            let at = offset + (y - top) * stride + (x - left) * 4;
                            // SAFETY: (x, y) is inside the buffer, checked above to lie inside its `len` bytes of memory.
                            // The client may write it meanwhile (a torn pixel) or cut the file short (Smithay's SIGBUS
                            // handler, which ends that client).
                            unsafe { memory.add(at).cast::<u32>().read_unaligned() }
                        });
                    }
                }
            })
        });
        if matches!(drawn, Some(Err(_))) {
            self.ended = buffer.and_then(|b| b.client()).map(|c| c.id());
        }
        if !matches!(drawn, Some(Ok(()))) {
            rects.iter().for_each(|r| panel.paint(*r, |_, _| 0));
        }
    }

    /// Draws the whole frame on the GPU: the UI where no app covers it, the app in front, the pointer. A client's buffer
    /// the GPU cannot take ends that client with a protocol error, and its window lets go of it (#969): else every frame
    /// would try it again. An error: the GPU is lost.
    #[cfg(feature = "gpu")]
    fn draw_gpu(&mut self) -> std::io::Result<()> {
        use smithay::backend::renderer::buffer_dimensions;
        use smithay::backend::renderer::ImportAll;
        use smithay::utils::Rectangle;
        let mut shown = vec![(UI, self.place(UI), self.ui_seen())];
        if self.front != UI {
            shown.push((self.front, self.place(self.front), self.place(self.front)));
        }
        let buffers: Vec<Option<WlBuffer>> = shown.iter().map(|&(id, ..)| self.window(id).and_then(|w| w.buffer.clone())).collect();
        let (pointer, mut ended, mut refused) = (self.pointer, None, vec![]);
        let Some((gpu, target)) = self.screen.gpu() else { return Ok(()) };
        // shortcut: shared memory is uploaded whole each frame; by the surface's damage if a board shows it slow.
        let textures: Vec<_> = buffers
            .iter()
            .zip(&shown)
            .map(|(b, &(id, ..))| {
                let b = b.as_ref()?;
                let whole = [Rectangle::from_size(buffer_dimensions(b).unwrap_or_default())];
                match gpu.renderer.import_buffer(b, None, &whole) {
                    Some(Ok(texture)) => Some(texture),
                    _ => {
                        ended = b.client().map(|c| c.id());
                        b.post_error(0u32, "the buffer cannot be drawn"); // disconnects its client
                        refused.push(id);
                        None
                    }
                }
            })
            .collect();
        let layers: Vec<_> = shown.iter().zip(&textures).map(|(&(_, place, seen), t)| crate::gpu::Layer { texture: t.as_ref(), place, seen }).collect();
        let drawn = match target {
            crate::screen::Target::Scanout(dmabuf, _) => gpu.draw(dmabuf, &layers, pointer),
            #[cfg(test)]
            crate::screen::Target::Memory(memory) => gpu.draw(memory, &layers, pointer),
        };
        self.ended = self.ended.take().or(ended);
        for w in self.windows.iter_mut().filter(|w| refused.contains(&w.id)) {
            w.buffer = None;
        }
        drawn.map_err(|e| std::io::Error::other(format!("the GPU: {e}")))
    }

    /// The frame painted last is on the display.
    pub fn flipped(&mut self) {
        self.screen.flipped();
        let callbacks = std::mem::take(&mut self.in_flight);
        self.answer(callbacks);
        if !std::mem::replace(&mut self.shown, true) {
            // The line the boot test and a device run look for, as the KMS backend prints it.
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            eprintln!("oscairn-timing: shell first frame ms={now}");
        }
    }
}

/// The compositor with its sockets, run one turn at a time.
pub struct Shell {
    pub display: Display<Server>,
    pub server: Server,
    pub listener: Option<ListeningSocket>,
    /// When to listen again, after a connection could not be taken (no file descriptors left).
    listen_at: Instant,
    pub input: Option<crate::input::Input>,
}

impl Shell {
    pub fn new(display: Display<Server>, server: Server, listener: Option<ListeningSocket>, input: Option<crate::input::Input>) -> Shell {
        Shell { display, server, listener, listen_at: Instant::now(), input }
    }

    /// Waits for something to do, at most `most`, and does it. An error: the display is lost.
    pub fn turn(&mut self, most: Duration) -> std::io::Result<()> {
        self.display.flush_clients()?;
        let poll = |fd: Option<RawFd>| libc::pollfd { fd: fd.unwrap_or(-1), events: libc::POLLIN, revents: 0 }; // -1: skipped
        let listening = self.listener.as_ref().filter(|_| Instant::now() >= self.listen_at);
        let mut fds = [
            poll(listening.map(|l| l.as_raw_fd())),
            poll(self.server.screen.events_fd()),
            poll(self.input.as_ref().map(|i| i.as_raw_fd())),
            poll(self.server.control.as_ref().map(|c| c.as_raw_fd())),
            poll(Some(self.display.backend().poll_fd().as_raw_fd())),
        ];
        let wait = self.server.wait().map_or(most, |w| w.min(most));
        // Rounded up: a wait cut to 0 ms would spin until it is over.
        let ms = wait.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
        // SAFETY: `fds` is an array of that many pollfd.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) } < 0 {
            let e = std::io::Error::last_os_error();
            return if e.kind() == std::io::ErrorKind::Interrupted { Ok(()) } else { Err(e) };
        }
        let ready = fds.map(|f| f.revents != 0);
        if ready[0] {
            self.accept();
        }
        if ready[3] {
            self.server.asked();
        }
        if ready[2] {
            if let Some(input) = &mut self.input {
                input.read(&mut self.server);
            }
        }
        if ready[4] {
            self.display.dispatch_clients(&mut self.server)?;
        }
        if self.server.screen.flip_done(ready[1])? {
            self.server.flipped();
        }
        self.server.tell();
        self.server.draw()?;
        if let Some(client) = self.server.ended.take() {
            // The library clears an ended client away only as some client is read: this one, now. What it says is no matter.
            let _ = self.display.backend().dispatch_single_client(&mut self.server, client);
        }
        Ok(())
    }

    fn accept(&mut self) {
        let mut clients = 0;
        self.display.backend().handle().with_all_clients(|_| clients += 1);
        match self.listener.as_ref().map(|l| l.accept()) {
            // More connections than apps there can be: dropped, which closes it.
            Some(Ok(Some(_))) if clients > MOST => {}
            Some(Ok(Some(stream))) => {
                if let Err(e) = self.server.connect(stream, false) {
                    eprintln!("oscairn-compositor: a client was not taken: {e}");
                }
            }
            Some(Err(e)) => {
                eprintln!("oscairn-compositor: accepting a client: {e}");
                self.listen_at = Instant::now() + Duration::from_secs(1);
            }
            _ => {}
        }
    }
}
