// SPDX-License-Identifier: AGPL-3.0-or-later
//! The compositor with real Wayland clients on sockets and a display in memory: what is on the screen, who gets the
//! touches and keys, and what hostile clients cannot do.

use crate::paint::Turn;
use crate::screen::Screen;
use crate::server::{Server, Shell};
use serde_json::{json, Value};
use smithay::reexports::wayland_server::Display;
use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::sync::mpsc::{channel, Sender};
use std::time::{Duration, Instant};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_callback, wl_compositor::WlCompositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool::WlShmPool, wl_surface::WlSurface,
    wl_touch,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// The logical picture: 64 x 40 on a panel mounted a quarter turned, 40 x 64.
const W: i32 = 64;
const H: i32 = 40;
const BAR: i32 = 8;
const RED: u32 = 0x00ff_0000;
const GREEN: u32 = 0x0000_ff00;
const BLUE: u32 = 0x0000_00ff;

type Job = Box<dyn FnOnce(&mut Shell) + Send>;

/// The compositor on a thread of its own, as its sockets see it.
struct Running {
    jobs: Sender<Job>,
    control: UnixDatagram,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    fn start() -> Running {
        Running::start_on(|| Screen::memory(H as usize, W as usize, Turn::Quarter))
    }

    /// On a display the GPU draws (Mesa's software device standing in for it), clients' pictures as textures.
    #[cfg(feature = "gpu")]
    fn start_on_gpu() -> Running {
        Running::start_on(|| Screen::gpu_memory(H as usize, W as usize, Turn::Quarter))
    }

    /// `screen` is made on the compositor's thread, as an OpenGL context is that thread's.
    fn start_on(screen: impl FnOnce() -> Screen + Send + 'static) -> Running {
        let (jobs, todo) = channel::<Job>();
        let (ours, control) = UnixDatagram::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        control.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let thread = std::thread::spawn(move || {
            let display = Display::new().unwrap();
            let server = Server::new(&display, screen(), Some(ours));
            let mut shell = Shell::new(display, server, None, None);
            loop {
                match todo.try_recv() {
                    Ok(job) => job(&mut shell),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    Err(_) => shell.turn(Duration::from_millis(2)).unwrap(),
                }
            }
        });
        let running = Running { jobs, control, thread: Some(thread) };
        running.say(json!({"bar": BAR}));
        running
    }

    fn on<T: Send + 'static>(&self, f: impl FnOnce(&mut Shell) -> T + Send + 'static) -> T {
        let (tx, rx) = channel();
        self.jobs.send(Box::new(move |s| drop(tx.send(f(s))))).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).expect("the compositor runs")
    }

    fn say(&self, message: Value) {
        self.control.send(message.to_string().as_bytes()).unwrap();
    }

    fn heard(&self) -> Value {
        let mut buffer = [0; 65536];
        let n = self.control.recv(&mut buffer).expect("the compositor says something");
        serde_json::from_slice(&buffer[..n]).unwrap()
    }

    /// The pixel shown at a point of the picture.
    fn pixel(&self, x: i32, y: i32) -> u32 {
        // A quarter turn: the picture's (x, y) is the panel's (H - 1 - y, x).
        self.on(move |s| s.server.screen.front()[(x * H + H - 1 - y) as usize]) & 0x00ff_ffff
    }

    #[track_caller]
    fn shows(&self, points: &[(i32, i32, u32)]) {
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            let seen: Vec<_> = points.iter().map(|&(x, y, _)| (x, y, self.pixel(x, y))).collect();
            if seen == points {
                return;
            }
            assert!(Instant::now() < end, "shown {seen:x?}, not {points:x?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn socket(&self, ui: bool) -> UnixStream {
        let (theirs, ours) = UnixStream::pair().unwrap();
        self.on(move |s| s.server.connect(theirs, ui).unwrap());
        ours
    }

    fn client(&self, ui: bool) -> Client {
        Client::new(self.socket(ui))
    }

    /// The UI, all red.
    fn ui(&self) -> Client {
        let mut c = self.client(true);
        c.window("Oscairn");
        c.fill(RED);
        self.shows(&[(0, 0, RED), (W - 1, H - 1, RED)]);
        c
    }

    fn app(&self, title: &str, color: u32) -> Client {
        let mut c = self.client(false);
        c.window(title);
        c.fill(color);
        c
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let (tx, _) = channel();
        drop(std::mem::replace(&mut self.jobs, tx));
        let ended = self.thread.take().unwrap().join();
        if !std::thread::panicking() {
            ended.expect("the compositor did not panic");
        }
    }
}

#[derive(Default)]
struct Seen {
    size: (i32, i32),
    activated: bool,
    configured: bool,
    closed: bool,
    frames: usize,
    events: Vec<String>,
}

struct Client {
    queue: EventQueue<Seen>,
    seen: Seen,
    compositor: WlCompositor,
    shm: wl_shm::WlShm,
    wm: xdg_wm_base::XdgWmBase,
    surface: Option<(WlSurface, xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel)>,
    /// The memory files of its buffers.
    files: Vec<std::fs::File>,
}

impl Client {
    fn new(stream: UnixStream) -> Client {
        let connection = Connection::from_socket(stream).unwrap();
        let (globals, queue) = registry_queue_init::<Seen>(&connection).unwrap();
        let q = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&q, 1..=7, ()).unwrap();
        seat.get_touch(&q, ());
        seat.get_pointer(&q, ());
        seat.get_keyboard(&q, ());
        let (compositor, shm, wm) = (globals.bind(&q, 1..=4, ()).unwrap(), globals.bind(&q, 1..=1, ()).unwrap(), globals.bind(&q, 1..=1, ()).unwrap());
        Client { queue, seen: Seen::default(), compositor, shm, wm, surface: None, files: vec![] }
    }

    fn turn(&mut self) {
        self.queue.roundtrip(&mut self.seen).unwrap();
    }

    /// Whether the connection still stands.
    fn alive(&mut self) -> bool {
        self.queue.roundtrip(&mut self.seen).is_ok()
    }

    fn open(&mut self, title: &str) {
        let q = self.queue.handle();
        let surface = self.compositor.create_surface(&q, ());
        let xdg = self.wm.get_xdg_surface(&surface, &q, ());
        let top = xdg.get_toplevel(&q, ());
        top.set_title(title.into());
        surface.commit();
        self.surface = Some((surface, xdg, top));
    }

    fn window(&mut self, title: &str) {
        self.open(title);
        self.until(|s| s.configured);
    }

    #[track_caller]
    fn until(&mut self, done: impl Fn(&Seen) -> bool) {
        let end = Instant::now() + Duration::from_secs(3);
        while !done(&self.seen) {
            assert!(Instant::now() < end, "never came: {:?} {:?}", self.seen.size, self.seen.events);
            self.turn();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn buffer(&mut self, w: i32, h: i32, color: u32) -> WlBuffer {
        let q = self.queue.handle();
        // SAFETY: memfd_create's descriptor, checked, is this File's alone.
        let mut file = unsafe {
            let fd = libc::memfd_create(c"test".as_ptr(), 0);
            assert!(fd >= 0);
            std::fs::File::from_raw_fd(fd)
        };
        file.write_all(&color.to_ne_bytes().repeat((w * h) as usize)).unwrap();
        let pool = self.shm.create_pool(file.as_fd(), w * h * 4, &q, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, &q, ());
        self.files.push(file);
        buffer
    }

    fn surface(&self) -> &WlSurface {
        &self.surface.as_ref().unwrap().0
    }

    fn attach(&mut self, buffer: &WlBuffer, damage: (i32, i32, i32, i32)) {
        let q = self.queue.handle();
        let s = self.surface();
        s.attach(Some(buffer), 0, 0);
        s.damage_buffer(damage.0, damage.1, damage.2, damage.3);
        s.frame(&q, ());
        s.commit();
        self.turn();
    }

    /// Fills the window, at the size it was told.
    fn fill(&mut self, color: u32) {
        let (w, h) = self.seen.size;
        let buffer = self.buffer(w, h, color);
        self.attach(&buffer, (0, 0, w, h));
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Seen {
    fn event(_: &mut Seen, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Seen>) {}
}
impl Dispatch<xdg_surface::XdgSurface, ()> for Seen {
    fn event(s: &mut Seen, x: &xdg_surface::XdgSurface, e: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Seen>) {
        if let xdg_surface::Event::Configure { serial } = e {
            x.ack_configure(serial);
            s.configured = true;
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Seen {
    fn event(s: &mut Seen, _: &xdg_toplevel::XdgToplevel, e: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Seen>) {
        match e {
            xdg_toplevel::Event::Configure { width, height, states } => {
                s.size = (width, height);
                s.activated = states.chunks_exact(4).any(|c| c == (xdg_toplevel::State::Activated as u32).to_ne_bytes());
            }
            xdg_toplevel::Event::Close => s.closed = true,
            _ => {}
        }
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for Seen {
    fn event(s: &mut Seen, _: &wl_callback::WlCallback, _: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Seen>) {
        s.frames += 1;
    }
}
impl Dispatch<wl_touch::WlTouch, ()> for Seen {
    fn event(s: &mut Seen, _: &wl_touch::WlTouch, e: wl_touch::Event, _: &(), _: &Connection, _: &QueueHandle<Seen>) {
        match e {
            wl_touch::Event::Down { id, x, y, .. } => s.events.push(format!("down {id} {x} {y}")),
            wl_touch::Event::Motion { id, x, y, .. } => s.events.push(format!("move {id} {x} {y}")),
            wl_touch::Event::Up { id, .. } => s.events.push(format!("up {id}")),
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for Seen {
    fn event(s: &mut Seen, _: &wl_pointer::WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Seen>) {
        if let wl_pointer::Event::Button { button, .. } = e {
            s.events.push(format!("button {button}"));
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for Seen {
    fn event(s: &mut Seen, _: &wl_keyboard::WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Seen>) {
        if let wl_keyboard::Event::Key { key, state, .. } = e {
            s.events.push(format!("key {key} {}", if state == wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed) { "down" } else { "up" }));
        }
    }
}
delegate_noop!(Seen: ignore WlCompositor);
delegate_noop!(Seen: ignore wl_shm::WlShm);
delegate_noop!(Seen: ignore WlShmPool);
delegate_noop!(Seen: ignore WlBuffer);
delegate_noop!(Seen: ignore WlSurface);
delegate_noop!(Seen: ignore wl_seat::WlSeat);
delegate_noop!(Seen: ignore xdg_wm_base::XdgWmBase);

#[test]
fn an_app_shows_below_the_bar_and_goes_when_it_ends() {
    an_app_shows_below_the_bar_and_goes_when_it_ends_on(Running::start());
}

#[cfg(feature = "gpu")]
#[test]
fn an_app_shows_below_the_bar_and_goes_when_it_ends_on_the_gpu() {
    an_app_shows_below_the_bar_and_goes_when_it_ends_on(Running::start_on_gpu());
}

fn an_app_shows_below_the_bar_and_goes_when_it_ends_on(c: Running) {
    let mut ui = c.ui();
    assert_eq!(ui.seen.size, (W, H), "the UI has the whole picture");
    let app = c.app("Stepper", GREEN);
    assert_eq!(app.seen.size, (W, H - BAR), "an app has what the bar leaves");
    c.shows(&[(0, BAR - 1, RED), (0, BAR, GREEN), (W - 1, H - 1, GREEN)]);
    assert_eq!(c.heard(), json!({"front": 0, "apps": []}));
    assert_eq!(c.heard(), json!({"front": 1, "apps": [{"id": 1, "title": "Stepper", "pid": std::process::id()}]}));
    // The UI draws on beneath: only its bar is seen.
    ui.fill(BLUE);
    c.shows(&[(0, BAR - 1, BLUE), (0, BAR, GREEN)]);
    drop(app);
    c.shows(&[(0, 0, BLUE), (0, BAR, BLUE), (W - 1, H - 1, BLUE)]);
    assert_eq!(c.heard(), json!({"front": 0, "apps": []}));
}

#[test]
fn the_ui_hides_an_app_and_brings_it_back() {
    the_ui_hides_an_app_and_brings_it_back_on(Running::start());
}

#[cfg(feature = "gpu")]
#[test]
fn the_ui_hides_an_app_and_brings_it_back_on_the_gpu() {
    the_ui_hides_an_app_and_brings_it_back_on(Running::start_on_gpu());
}

fn the_ui_hides_an_app_and_brings_it_back_on(c: Running) {
    let _ui = c.ui();
    let (mut a, mut b) = (c.app("A", GREEN), c.app("B", BLUE));
    c.shows(&[(0, 0, RED), (5, 20, BLUE)]);
    a.until(|s| !s.activated);
    b.until(|s| s.activated);
    c.say(json!({"front": 0}));
    c.shows(&[(5, 20, RED)]);
    c.say(json!({"front": 1}));
    c.shows(&[(5, 20, GREEN)]);
    a.until(|s| s.activated);
    c.say(json!({"front": 77})); // no such app: nothing changes
    c.say(json!({"bar": 20}));
    a.until(|s| s.size == (W, H - 20));
    c.shows(&[(5, 19, RED), (5, 20, GREEN)]);
}

#[test]
fn only_what_changed_is_painted_and_both_buffers_catch_up() {
    let c = Running::start();
    let mut ui = c.ui();
    // Buffers of one color with small damage, which shows what was painted from which. After a small frame, the next
    // paints its own damage and what the buffer it goes to missed, that small one's, and nothing else.
    let red = ui.buffer(W, H, RED);
    ui.attach(&red, (0, 0, 1, 1));
    ui.until(|s| s.frames == 2);
    let blue = ui.buffer(W, H, BLUE);
    ui.attach(&blue, (0, 0, 4, 4));
    c.shows(&[(0, 0, BLUE), (3, 3, BLUE), (4, 4, RED), (30, 30, RED)]);
    let green = ui.buffer(W, H, GREEN);
    ui.attach(&green, (10, 10, 4, 4));
    c.shows(&[(10, 10, GREEN), (13, 13, GREEN), (14, 14, RED), (3, 3, GREEN), (4, 4, RED), (30, 30, RED)]);
    ui.attach(&green, (0, 0, W, H));
    c.shows(&[(0, 0, GREEN), (W - 1, H - 1, GREEN)]);
}

#[test]
fn touch_goes_to_what_is_under_it_and_the_bar_brings_the_ui_back() {
    let c = Running::start();
    let mut ui = c.ui();
    let mut app = c.app("Stepper", GREEN);
    c.shows(&[(5, 20, GREEN)]);
    c.on(|s| {
        s.server.touch_down(Some(0), 10., 20.);
        s.server.touch_move(Some(0), 11., 2.); // over the bar, still the app's
        s.server.touch_up(Some(0));
        s.server.touch_frame();
    });
    app.until(|s| s.events.len() == 3);
    assert_eq!(app.seen.events, ["down 0 10 12", "move 0 11 -6", "up 0"], "in the app's own coordinates");
    c.shows(&[(5, 20, GREEN)]);
    c.on(|s| {
        s.server.touch_down(Some(0), 3., 2.);
        s.server.touch_up(Some(0));
        s.server.touch_frame();
    });
    ui.until(|s| s.events.len() == 2);
    assert_eq!(ui.seen.events, ["down 0 3 2", "up 0"]);
    c.shows(&[(5, 20, RED)]);
    assert_eq!(app.seen.events.len(), 3);
}

#[test]
fn the_panels_keys_reach_the_app_in_front_only() {
    let c = Running::start();
    let mut ui = c.ui();
    c.on(|s| s.server.key(30, true)); // a computer keyboard is the UI's from its first picture
    c.say(json!({"key": "down"})); // no app: the UI has read the panel itself
    let mut app = c.app("Stepper", GREEN);
    c.shows(&[(5, 20, GREEN)]);
    c.say(json!({"key": "ok"}));
    app.until(|s| s.events.len() == 2);
    assert_eq!(app.seen.events, ["key 28 down", "key 28 up"]);
    c.on(|s| s.server.key(125, true)); // the Super key of a computer keyboard: back to the UI
    c.shows(&[(5, 20, RED)]);
    c.on(|s| s.server.key(125, false)); // its release too, never the UI's without its press
    c.on(|s| s.server.key(108, true));
    ui.until(|s| s.events.iter().any(|e| e == "key 108 down"));
    assert_eq!(ui.seen.events, ["key 30 down", "key 108 down"]);
    app.turn();
    assert_eq!(app.seen.events.len(), 2);
}

#[test]
fn a_mouse_has_a_pointer_and_a_click_on_the_bar_brings_the_ui_back() {
    a_mouse_has_a_pointer_and_a_click_on_the_bar_brings_the_ui_back_on(Running::start());
}

#[cfg(feature = "gpu")]
#[test]
fn a_mouse_has_a_pointer_and_a_click_on_the_bar_brings_the_ui_back_on_the_gpu() {
    a_mouse_has_a_pointer_and_a_click_on_the_bar_brings_the_ui_back_on(Running::start_on_gpu());
}

fn a_mouse_has_a_pointer_and_a_click_on_the_bar_brings_the_ui_back_on(c: Running) {
    let mut ui = c.ui();
    let mut app = c.app("Stepper", GREEN);
    c.on(|s| s.server.pointer_to(20., 20.));
    c.shows(&[(20, 20, 0), (21, 22, 0x00ff_ffff), (19, 20, GREEN)]);
    c.on(|s| s.server.button(0x110, true));
    app.until(|s| s.events == ["button 272"]);
    c.on(|s| s.server.button(0x110, false));
    c.on(|s| s.server.pointer_to(-50., 2.));
    c.shows(&[(20, 20, GREEN), (0, 2, 0)]);
    c.on(|s| s.server.button(0x110, true));
    ui.until(|s| s.events == ["button 272"]);
    c.shows(&[(5, 20, RED)]);
}

#[test]
fn a_hidden_app_is_asked_for_no_frames() {
    let c = Running::start();
    let _ui = c.ui();
    let mut app = c.app("Stepper", GREEN);
    app.until(|s| s.frames == 1);
    c.say(json!({"front": 0}));
    app.until(|s| !s.activated);
    app.fill(BLUE);
    std::thread::sleep(Duration::from_millis(60));
    app.turn();
    assert_eq!(app.seen.frames, 1);
    c.say(json!({"front": 1}));
    app.until(|s| s.frames == 2);
    c.shows(&[(5, 20, BLUE)]);
}

#[test]
fn an_app_takes_the_front_by_itself_once() {
    let c = Running::start();
    let _ui = c.ui();
    let mut app = c.app("Stepper", GREEN);
    c.shows(&[(5, 20, GREEN)]);
    // In front, another window of its own comes over the first.
    app.seen.configured = false;
    let first = app.surface.take();
    app.window("Dialog");
    app.fill(BLUE);
    c.shows(&[(5, 20, BLUE)]);
    c.say(json!({"front": 0}));
    c.shows(&[(5, 20, RED)]);
    // Its window gone and there again, or a new one, while the UI is in front: the UI stays.
    let unmap = |app: &mut Client| {
        app.surface().attach(None, 0, 0);
        app.surface().commit();
        app.seen.configured = false;
        app.surface().commit();
        app.turn();
    };
    unmap(&mut app);
    app.fill(BLUE);
    app.seen.configured = false;
    app.window("Another");
    app.fill(BLUE);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(c.pixel(5, 20), RED);
    // Another app's first picture still comes, over it too, and it does not take the front from that one.
    let _other = c.app("Deck", GREEN);
    c.shows(&[(5, 20, GREEN)]);
    unmap(&mut app);
    app.fill(BLUE);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(c.pixel(5, 20), GREEN);
    // The UI brings it back when it is asked to.
    c.say(json!({"front": 3}));
    c.shows(&[(5, 20, BLUE)]);
    drop(first);
}

#[test]
fn a_hidden_windows_callbacks_are_bounded() {
    let c = Running::start();
    let _ui = c.ui();
    let mut app = c.app("Stepper", GREEN);
    app.until(|s| s.frames == 1);
    c.say(json!({"front": 0}));
    app.until(|s| !s.activated);
    let q = app.queue.handle();
    for _ in 0..100 {
        app.surface().frame(&q, ());
        app.surface().commit();
    }
    app.until(|s| s.frames == 1 + 100 - 32);
    std::thread::sleep(Duration::from_millis(60));
    app.turn();
    assert_eq!(app.seen.frames, 1 + 100 - 32, "the last ones wait, as a hidden app's do");
    c.say(json!({"front": 1}));
    app.until(|s| s.frames == 101);
    // A surface that is no window is never shown: its are bounded too.
    let bare = app.compositor.create_surface(&q, ());
    for _ in 0..100 {
        bare.frame(&q, ());
        bare.commit();
    }
    app.until(|s| s.frames == 101 + 100 - 32);
}

#[test]
fn frames_keep_to_the_rate_the_ui_asks() {
    let c = Running::start();
    let mut ui = c.ui();
    c.say(json!({"fps": 20}));
    ui.fill(BLUE);
    ui.until(|s| s.frames == 2);
    let start = Instant::now();
    for n in 3..7 {
        ui.fill(BLUE);
        ui.until(|s| s.frames == n);
    }
    assert!(start.elapsed() >= Duration::from_millis(3 * 48), "four more frames in {:?}", start.elapsed());
}

#[test]
fn a_client_that_draws_nothing_new_is_paced_too() {
    let c = Running::start();
    let mut ui = c.ui();
    let q = ui.queue.handle();
    ui.until(|s| s.frames == 1);
    let start = Instant::now();
    for n in 2..7 {
        ui.surface().frame(&q, ());
        ui.surface().commit();
        ui.until(|s| s.frames == n);
    }
    assert!(start.elapsed() >= Duration::from_millis(4 * 16), "five empty frames in {:?}", start.elapsed());
}

#[test]
fn an_app_cannot_pass_for_the_ui() {
    let c = Running::start();
    // First on the socket, with the UI's title: still an app, and nothing shows before the UI has drawn.
    let app = c.app("Oscairn", GREEN);
    assert_eq!(app.seen.size, (W, H - BAR));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(c.pixel(5, 20), 0);
    let _ui = {
        let mut ui = c.client(true);
        ui.window("Oscairn");
        ui.fill(RED);
        ui
    };
    c.shows(&[(0, 0, RED), (5, 20, GREEN)]);
}

#[test]
fn a_buffer_smaller_than_the_window_leaves_black() {
    a_buffer_smaller_than_the_window_leaves_black_on(Running::start());
}

#[cfg(feature = "gpu")]
#[test]
fn a_buffer_smaller_than_the_window_leaves_black_on_the_gpu() {
    a_buffer_smaller_than_the_window_leaves_black_on(Running::start_on_gpu());
}

fn a_buffer_smaller_than_the_window_leaves_black_on(c: Running) {
    let _ui = c.ui();
    let mut app = c.client(false);
    app.window("Small");
    let small = app.buffer(4, 4, GREEN);
    app.attach(&small, (i32::MIN, i32::MIN, i32::MAX, i32::MAX));
    app.attach(&small, (-100, -100, i32::MAX, i32::MAX));
    c.shows(&[(3, BAR + 3, GREEN), (4, BAR + 3, 0), (W - 1, H - 1, 0), (0, 0, RED)]);
}

#[test]
fn a_client_that_cuts_its_memory_short_ends_alone() {
    a_client_that_cuts_its_memory_short_ends_alone_on(Running::start());
}

#[cfg(feature = "gpu")]
#[test]
fn a_client_that_cuts_its_memory_short_ends_alone_on_the_gpu() {
    a_client_that_cuts_its_memory_short_ends_alone_on(Running::start_on_gpu());
}

fn a_client_that_cuts_its_memory_short_ends_alone_on(c: Running) {
    let mut ui = c.ui();
    let mut app = c.app("Cutter", GREEN);
    c.shows(&[(5, 20, GREEN)]);
    app.files.iter().for_each(|f| f.set_len(0).unwrap());
    let q = app.queue.handle();
    app.surface().damage_buffer(0, 0, W, H);
    app.surface().frame(&q, ());
    app.surface().commit();
    let end = Instant::now() + Duration::from_secs(3);
    while app.alive() {
        assert!(Instant::now() < end, "it was let go on");
    }
    c.shows(&[(5, 20, RED)]);
    ui.fill(BLUE);
    c.shows(&[(5, 20, BLUE)]);
}

#[test]
fn a_client_that_breaks_the_protocol_ends_alone() {
    let c = Running::start();
    let mut ui = c.ui();
    // Drawing before a size was given.
    let mut app = c.client(false);
    app.open("Early");
    let buffer = app.buffer(4, 4, GREEN);
    app.surface().attach(Some(&buffer), 0, 0);
    app.surface().commit();
    assert!(!app.alive());
    // Bytes that are no message at all, and messages of the largest size.
    for junk in [vec![0xff; 4096], vec![0; 4096], b"\x01\0\0\0\0\0\xff\xff".repeat(64)] {
        let mut socket = c.socket(false);
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = socket.write_all(&junk);
        let _ = socket.shutdown(std::net::Shutdown::Write);
        let _ = socket.read_to_end(&mut vec![]);
    }
    c.shows(&[(5, 20, RED)]);
    ui.fill(BLUE);
    c.shows(&[(5, 20, BLUE)]);
}

#[test]
fn surfaces_over_the_count_are_told_to_close() {
    let c = Running::start();
    let _ui = c.ui();
    let mut app = c.client(false);
    for n in 0..32 {
        app.seen.configured = false;
        app.window(&format!("{n}"));
    }
    assert!(!app.seen.closed);
    app.open("one more");
    app.until(|s| s.closed);
    // The UI's second window is refused as well: it has one.
    let mut ui = c.client(true);
    ui.open("another");
    ui.until(|s| s.closed);
}

#[test]
fn a_ui_that_draws_nothing_is_noticed() {
    let c = Running::start();
    assert_eq!(c.on(|s| s.server.blank()), Duration::ZERO, "it has no window yet");
    let mut ui = c.client(true);
    ui.window("Oscairn");
    std::thread::sleep(Duration::from_millis(20));
    assert!(c.on(|s| s.server.blank()) >= Duration::from_millis(20));
    ui.fill(RED);
    c.shows(&[(0, 0, RED)]);
    assert_eq!(c.on(|s| s.server.blank()), Duration::ZERO);
}
