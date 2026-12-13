// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-wl-spike: a measurement spike for the device Wayland shell (#263), not a product.
//!
//!   oscairn-wl-spike [--card /dev/dri/card0] [--rotation 0|90|270] [--socket wayland-0] [--size 1280x720]
//!
//! Owns the display (DRM master, two dumb buffers, legacy page flips) and shows the first
//! xdg_toplevel full screen at --size, copying each committed wl_shm buffer's damage into the back
//! buffer, turned as Slint's KMS backend turns its picture (SLINT_KMS_ROTATION). A frame callback is
//! answered when the frame holding that commit is on screen, so the client draws at most once a
//! refresh. With OSCAIRN_WL_STATS set, one line on stderr after each burst of frames (400 ms
//! without one), as the vendored KMS backend's SLINT_KMS_FRAME_STATS: frames, rate, copy time,
//! pixels copied. No input, no second surface, no cursor.
use smithay::{
    delegate_compositor, delegate_shm, delegate_xdg_shell,
    input::{Seat, SeatHandler, SeatState},
    reexports::{
        drm::{
            self,
            buffer::DrmFourcc,
            control::{connector, crtc, framebuffer, Device as ControlDevice, Event, PageFlipFlags},
        },
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::{wl_buffer, wl_callback, wl_seat, wl_shm, wl_surface::WlSurface},
            Client, Display, ListeningSocket,
        },
    },
    utils::Serial,
    wayland::{
        buffer::BufferHandler,
        compositor::{with_states, BufferAssignment, CompositorClientState, CompositorHandler, CompositorState, Damage, SurfaceAttributes},
        shell::xdg::{PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData},
        shm::{with_buffer_contents, ShmHandler, ShmState},
    },
};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Card(std::fs::File);
impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Card {}
impl ControlDevice for Card {}

/// A rectangle in the client's buffer: x, y, w, h.
type Rect = (i32, i32, i32, i32);

struct Screen {
    card: Card,
    crtc: crtc::Handle,
    fbs: [framebuffer::Handle; 2],
    maps: [*mut u32; 2],
    pitch: usize, // in pixels
    w: usize,     // the panel's own size (720 x 1280 on the FANTOM-07)
    h: usize,
    shown: usize,
    flipping: bool,
}

#[derive(Default)]
struct Stats {
    frames: u32,
    copy: Duration,
    copy_max: Duration,
    pixels: u64,
    first: Option<Instant>,
    last: Option<Instant>,
    gap_max: Duration,
}

struct App {
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    shm_state: ShmState,
    seat_state: SeatState<App>, // xdg-shell's grabs name a seat; no wl_seat global is made
    screen: Screen,
    rotation: u32,
    size: (i32, i32),
    /// The latest committed buffer not yet copied, and the damage since the last copy.
    buffer: Option<wl_buffer::WlBuffer>,
    damage: Vec<Rect>,
    /// What the other dumb buffer missed: the last copy's damage (two buffers, so age 2).
    behind: Vec<Rect>,
    /// Frame callbacks waiting for the next copy, and those waiting for the flip in flight.
    callbacks: Vec<wl_callback::WlCallback>,
    in_flight: Vec<wl_callback::WlCallback>,
    stats: Option<Stats>,
    first_flip_logged: bool,
    start: Instant,
}

#[derive(Default)]
struct ClientState {
    compositor_state: CompositorClientState,
}
impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

impl BufferHandler for App {
    fn buffer_destroyed(&mut self, buffer: &wl_buffer::WlBuffer) {
        if self.buffer.as_ref() == Some(buffer) {
            self.buffer = None;
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl XdgShellHandler for App {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let size = self.size;
        surface.with_pending_state(|s| {
            s.size = Some(size.into());
            s.states.set(xdg_toplevel::State::Fullscreen);
            s.states.set(xdg_toplevel::State::Activated);
        });
    }
    fn new_popup(&mut self, _surface: PopupSurface, _positioner: PositionerState) {}
    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {}
    fn reposition_request(&mut self, _surface: PopupSurface, _positioner: PositionerState, _token: u32) {}
}

impl CompositorHandler for App {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }
    fn commit(&mut self, surface: &WlSurface) {
        // The toplevel's first configure goes out after its first commit, as xdg-shell asks.
        if let Some(top) = self.xdg_shell_state.toplevel_surfaces().iter().find(|t| t.wl_surface() == surface).cloned() {
            let sent = with_states(surface, |s| s.data_map.get::<XdgToplevelSurfaceData>().map(|d| d.lock().unwrap().initial_configure_sent).unwrap_or(true));
            if !sent {
                top.send_configure();
            }
        } else {
            return; // only the toplevel is shown
        }
        let (buffer, damage, callbacks) = with_states(surface, |s| {
            let mut guard = s.cached_state.get::<SurfaceAttributes>();
            let a = guard.current();
            (a.buffer.take(), std::mem::take(&mut a.damage), std::mem::take(&mut a.frame_callbacks))
        });
        self.callbacks.extend(callbacks);
        match buffer {
            Some(BufferAssignment::NewBuffer(b)) => {
                if let Some(old) = self.buffer.replace(b) {
                    old.release();
                }
            }
            Some(BufferAssignment::Removed) => {
                if let Some(old) = self.buffer.take() {
                    old.release();
                }
            }
            None => {}
        }
        for d in damage {
            self.damage.push(match d {
                Damage::Buffer(r) => (r.loc.x, r.loc.y, r.size.w, r.size.h),
                Damage::Surface(r) => (r.loc.x, r.loc.y, r.size.w, r.size.h),
            });
        }
    }
}

impl SeatHandler for App {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }
    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&WlSurface>) {}
    fn cursor_image(&mut self, _seat: &Seat<Self>, _image: smithay::input::pointer::CursorImageStatus) {}
}

delegate_compositor!(App);
delegate_shm!(App);
delegate_xdg_shell!(App);

impl App {
    /// Copies the latest buffer into the back dumb buffer and flips to it, unless a flip is in flight.
    fn draw(&mut self) {
        if self.screen.flipping {
            return;
        }
        let Some(buffer) = self.buffer.take() else {
            // Nothing new to show: answer the callbacks at once (a commit without a buffer).
            if !self.callbacks.is_empty() && self.damage.is_empty() {
                let t = self.start.elapsed().as_millis() as u32;
                for cb in self.callbacks.drain(..) {
                    cb.done(t);
                }
            }
            return;
        };
        let back = 1 - self.screen.shown;
        let mut rects = std::mem::take(&mut self.damage);
        let now_damage = rects.clone();
        rects.extend(self.behind.iter().copied());
        let t0 = Instant::now();
        let mut pixels = 0u64;
        let (rot, sw, sh) = (self.rotation, self.screen.w, self.screen.h);
        let dst = self.screen.maps[back];
        let dpitch = self.screen.pitch;
        let copied = with_buffer_contents(&buffer, |ptr, len, d| {
            if d.format != wl_shm::Format::Xrgb8888 && d.format != wl_shm::Format::Argb8888 {
                return Err(format!("format {:?}", d.format));
            }
            let (bw, bh, stride) = (d.width as usize, d.height as usize, d.stride as usize / 4);
            if d.offset < 0 || (d.offset as usize) + stride * 4 * bh > len {
                return Err("buffer out of its pool".into());
            }
            let src = unsafe { (ptr.add(d.offset as usize)) as *const u32 };
            for &(x, y, w, h) in &rects {
                let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
                let (x1, y1) = (((x + w).max(0) as usize).min(bw), ((y + h).max(0) as usize).min(bh));
                if x0 >= x1 || y0 >= y1 {
                    continue;
                }
                pixels += ((x1 - x0) * (y1 - y0)) as u64;
                unsafe { copy_turned(src, stride, dst, dpitch, sw, sh, rot, (x0, y0, x1, y1)) };
            }
            Ok(())
        });
        buffer.release();
        if let Ok(Err(e)) | Err(e) = copied.map_err(|e| format!("{e:?}")) {
            eprintln!("oscairn-wl-spike: buffer not shown: {e}");
            return;
        }
        let took = t0.elapsed();
        self.behind = now_damage;
        if let Err(e) = self.screen.card.page_flip(self.screen.crtc, self.screen.fbs[back], PageFlipFlags::EVENT, None) {
            eprintln!("oscairn-wl-spike: page flip: {e}");
            return;
        }
        self.screen.flipping = true;
        self.in_flight.append(&mut self.callbacks);
        if let Some(s) = self.stats.as_mut() {
            let now = Instant::now();
            if let Some(l) = s.last {
                s.gap_max = s.gap_max.max(now - l);
            }
            s.first.get_or_insert(now);
            s.last = Some(now);
            s.frames += 1;
            s.copy += took;
            s.copy_max = s.copy_max.max(took);
            s.pixels += pixels;
        }
    }

    fn flipped(&mut self) {
        self.screen.flipping = false;
        self.screen.shown = 1 - self.screen.shown;
        if !self.first_flip_logged {
            self.first_flip_logged = true;
            eprintln!("oscairn-timing: compositor first frame ms={}", unix_ms());
        }
        let t = self.start.elapsed().as_millis() as u32;
        for cb in self.in_flight.drain(..) {
            cb.done(t);
        }
    }

    fn burst_end(&mut self) {
        let Some(s) = self.stats.as_mut() else { return };
        let (Some(f), Some(l)) = (s.first, s.last) else { return };
        if l.elapsed() < Duration::from_millis(400) {
            return;
        }
        let span = (l - f).as_secs_f64();
        eprintln!(
            "oscairn-wl-spike stats: {} frames in {:.0} ms ({:.1}/s), copy mean {:.2} ms max {:.2} ms, gap max {:.1} ms, {:.0} px a frame",
            s.frames,
            span * 1000.,
            if span > 0. { (s.frames - 1) as f64 / span } else { 0. },
            s.copy.as_secs_f64() * 1000. / s.frames as f64,
            s.copy_max.as_secs_f64() * 1000.,
            s.gap_max.as_secs_f64() * 1000.,
            s.pixels as f64 / s.frames as f64
        );
        *s = Stats::default();
    }
}

/// Copies the rectangle (x0, y0)..(x1, y1) of the client's picture into the panel's buffer, turned
/// as Slint's software renderer turns (i-slint-renderer-software RotationInfo): for 90, the
/// picture's (x, y) lands at the panel's (sw - 1 - y, x); for 270 at (y, sh - 1 - x). Walked in
/// 16 x 16 tiles so the panel's (write-combined) memory is written a row run at a time.
#[allow(clippy::too_many_arguments)]
unsafe fn copy_turned(src: *const u32, spitch: usize, dst: *mut u32, dpitch: usize, sw: usize, sh: usize, rot: u32, r: (usize, usize, usize, usize)) {
    let (x0, y0, x1, y1) = r;
    match rot {
        90 | 270 => {
            // Panel rows: for 90, row = x; for 270, row = sh - 1 - x. Panel columns from y.
            const T: usize = 16;
            let mut ty = y0;
            while ty < y1 {
                let ty1 = (ty + T).min(y1);
                let mut tx = x0;
                while tx < x1 {
                    let tx1 = (tx + T).min(x1);
                    for x in tx..tx1 {
                        let row = if rot == 90 { x } else { sh - 1 - x };
                        let d = dst.add(row * dpitch);
                        if rot == 90 {
                            for y in (ty..ty1).rev() {
                                *d.add(sw - 1 - y) = *src.add(y * spitch + x);
                            }
                        } else {
                            for y in ty..ty1 {
                                *d.add(y) = *src.add(y * spitch + x);
                            }
                        }
                    }
                    tx = tx1;
                }
                ty = ty1;
            }
        }
        _ => {
            for y in y0..y1 {
                std::ptr::copy_nonoverlapping(src.add(y * spitch + x0), dst.add(y * dpitch + x0), x1 - x0);
            }
        }
    }
}

fn unix_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

fn open_screen(path: &str) -> Result<Screen, Box<dyn std::error::Error>> {
    let card = Card(std::fs::OpenOptions::new().read(true).write(true).open(path)?);
    let res = card.resource_handles()?;
    let conn = res
        .connectors()
        .iter()
        .filter_map(|&c| card.get_connector(c, false).ok())
        .find(|c| c.state() == connector::State::Connected)
        .ok_or("no connected connector")?;
    let mode = *conn.modes().first().ok_or("connector without modes")?;
    let crtc = conn
        .current_encoder()
        .and_then(|e| card.get_encoder(e).ok())
        .and_then(|e| e.crtc())
        .or_else(|| res.crtcs().first().copied())
        .ok_or("no crtc")?;
    let (w, h) = (mode.size().0 as u32, mode.size().1 as u32);
    let mut fbs = Vec::new();
    let mut maps = Vec::new();
    let mut pitch = 0;
    for _ in 0..2 {
        let mut db = card.create_dumb_buffer((w, h), DrmFourcc::Xrgb8888, 32)?;
        fbs.push(card.add_framebuffer(&db, 24, 32)?);
        pitch = drm::buffer::Buffer::pitch(&db) as usize / 4;
        let mut m = card.map_dumb_buffer(&mut db)?;
        m.fill(0);
        maps.push(m.as_mut_ptr() as *mut u32);
        std::mem::forget(m); // mapped for the process's life
        let _ = db; // a handle (Copy): the buffer lives as long as the card is open
    }
    card.set_crtc(crtc, Some(fbs[0]), (0, 0), &[conn.handle()], Some(mode))?;
    eprintln!("oscairn-wl-spike: display {w}x{h} (pitch {pitch} px), {:?}", mode.name());
    Ok(Screen { card, crtc, fbs: [fbs[0], fbs[1]], maps: [maps[0], maps[1]], pitch, w: w as usize, h: h as usize, shown: 0, flipping: false })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    eprintln!("oscairn-timing: compositor started ms={}", unix_ms());
    let args: Vec<String> = std::env::args().collect();
    let arg = |n: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1)).cloned();
    let rotation: u32 = arg("--rotation").map_or(Ok(0), |r| r.parse())?;
    let card = arg("--card").unwrap_or_else(|| "/dev/dri/card0".into());
    let name = arg("--socket").unwrap_or_else(|| "wayland-0".into());
    let size = arg("--size").unwrap_or_else(|| "1280x720".into());
    let (sw, sh) = size.split_once('x').ok_or("--size WxH")?;
    let size = (sw.parse()?, sh.parse()?);

    let screen = open_screen(&card)?;
    let mut display: Display<App> = Display::new()?;
    let dh = display.handle();
    let mut app = App {
        compositor_state: CompositorState::new::<App>(&dh),
        xdg_shell_state: XdgShellState::new::<App>(&dh),
        shm_state: ShmState::new::<App>(&dh, vec![]),
        seat_state: SeatState::new(),
        screen,
        rotation,
        size,
        buffer: None,
        damage: Vec::new(),
        behind: Vec::new(),
        callbacks: Vec::new(),
        in_flight: Vec::new(),
        stats: std::env::var_os("OSCAIRN_WL_STATS").map(|_| Stats::default()),
        first_flip_logged: false,
        start: Instant::now(),
    };
    let listener = ListeningSocket::bind(&name)?;
    eprintln!("oscairn-wl-spike: listening on {name}");
    let mut clients = Vec::new();
    loop {
        let mut fds = [
            libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: display.backend().poll_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: app.screen.card.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        let timeout = if app.stats.as_ref().is_some_and(|s| s.frames > 0) { 100 } else { -1 };
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 3, timeout) };
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e.into());
        }
        if fds[0].revents != 0 {
            if let Some(stream) = listener.accept()? {
                clients.push(dh.clone().insert_client(stream, Arc::new(ClientState::default()))?);
            }
        }
        if fds[1].revents != 0 {
            display.dispatch_clients(&mut app)?;
        }
        if fds[2].revents != 0 {
            for ev in app.screen.card.receive_events()? {
                if let Event::PageFlip(_) = ev {
                    app.flipped();
                }
            }
        }
        app.draw();
        app.burst_end();
        display.flush_clients()?;
    }
}
