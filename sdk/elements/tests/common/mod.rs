//! A platform with no display for the tests: each window is a buffer, and the event loop runs what other threads send
//! it (so the runner's link and timers work as in a window) until it is told to quit.
#![allow(dead_code)]

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
use slint::PhysicalSize;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;

pub const W: u32 = 480;
pub const H: u32 = 320;

enum Wake {
    Run(Box<dyn FnOnce() + Send>),
    Quit,
}

struct Headless {
    send: Sender<Wake>,
    wakes: Mutex<Receiver<Wake>>,
}

struct Proxy(Sender<Wake>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        self.0.send(Wake::Quit).map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }
    fn invoke_from_event_loop(&self, f: Box<dyn FnOnce() + Send>) -> Result<(), slint::EventLoopError> {
        self.0.send(Wake::Run(f)).map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }
}

thread_local! { static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) }; }

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        window.set_size(PhysicalSize::new(W, H));
        WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
        Ok(window)
    }

    fn run_event_loop(&self) -> Result<(), slint::PlatformError> {
        let wakes = self.wakes.lock().unwrap();
        loop {
            slint::platform::update_timers_and_animations();
            let wait = slint::platform::duration_until_next_timer_update().unwrap_or(Duration::from_millis(10)).min(Duration::from_millis(10));
            match wakes.recv_timeout(wait) {
                Ok(Wake::Run(f)) => f(),
                Ok(Wake::Quit) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.send.clone())))
    }
}

/// Installs the platform (once per process; later calls keep the first).
pub fn headless() {
    let (send, wakes) = channel();
    let _ = slint::platform::set_platform(Box::new(Headless { send, wakes: Mutex::new(wakes) }));
}

/// The window the last component made on this thread.
pub fn window() -> Rc<MinimalSoftwareWindow> {
    WINDOW.with(|w| w.borrow().clone()).expect("a window")
}

/// The window drawn whole, as `0xRRGGBB` per pixel (the software renderer's 565, widened).
pub fn draw() -> Vec<u32> {
    let window = window();
    window.request_redraw();
    let mut pixels = vec![Rgb565Pixel::default(); (W * H) as usize];
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, W as usize);
    });
    pixels
        .iter()
        .map(|p| {
            let (r, g, b) = ((p.0 >> 11) & 0x1f, (p.0 >> 5) & 0x3f, p.0 & 0x1f);
            ((u32::from(r) << 3) << 16) | ((u32::from(g) << 2) << 8) | (u32::from(b) << 3)
        })
        .collect()
}

/// A color as the 565 buffer keeps it.
pub fn in_565(rgb: u32) -> u32 {
    let (r, g, b) = ((rgb >> 16) & 0xf8, (rgb >> 8) & 0xfc, rgb & 0xf8);
    (r << 16) | (g << 8) | b
}

type Job = (Box<dyn FnOnce() + Send>, Sender<std::thread::Result<()>>);

/// Runs `f` on the one thread this process's Slint lives on (Slint refuses a second), the tests one at a time; a
/// panic in `f` is the caller's.
pub fn on_ui(f: impl FnOnce() + Send + 'static) {
    static UI: std::sync::OnceLock<Mutex<Sender<Job>>> = std::sync::OnceLock::new();
    let jobs = UI.get_or_init(|| {
        let (send, jobs) = channel::<Job>();
        std::thread::spawn(move || {
            headless();
            for (job, done) in jobs {
                let _ = done.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)));
            }
        });
        Mutex::new(send)
    });
    let (done, result) = channel();
    jobs.lock().unwrap_or_else(|p| p.into_inner()).send((Box::new(f), done)).unwrap();
    if let Err(panic) = result.recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
}
