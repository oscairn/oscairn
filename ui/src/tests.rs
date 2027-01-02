// SPDX-License-Identifier: AGPL-3.0-or-later
//! Scene tests: the shell's window rendered headless by Slint's software renderer into a buffer
//! (no window is shown), the area each change repaints taken from the renderer, and the shell
//! driven through a socket by a fake engine. Pictures for a look by eye go to target/screens/.

use crate::client::tests::{FakeEngine, WAIT};
use crate::client::Event;
use crate::shell::{self, Request};
use crate::theme;
use crate::topbar::{MeterSettings, Show};
use crate::nav::Action;
use crate::{Bar, HomeState, SetlistState, Shell};
use serde_json::json;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, Model, PhysicalSize, Rgb8Pixel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

pub const W: usize = 1280;
pub const H: usize = 720;

/// A platform with no display: each window is a buffer the test renders into.
struct Headless;

thread_local! { static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) }; }

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
        Ok(window)
    }
}

/// Home's tile of an app, by its name: what a profile lists decides where it is.
pub fn tile_of(ui: &Shell, name: &str) -> i32 {
    ui.global::<HomeState>().get_tiles().iter().position(|t| t.name == name).unwrap_or_else(|| panic!("no {name} tile")) as i32
}

/// What the top bar's title says in full: the path of what is open, "Part › Insert effects".
pub fn title(ui: &Shell) -> String {
    ui.global::<Bar>().get_path().row_data(0).map(|s| s.to_string()).unwrap_or_default()
}

/// Sets the bar's title (and Back) the way the shell does, for a picture of a screen made without it.
pub fn set_title(ui: &Shell, parts: &[&str]) {
    let parts: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
    let options: Vec<slint::SharedString> = crate::topbar::path_options(&parts).into_iter().map(Into::into).collect();
    let bar = ui.global::<Bar>();
    bar.set_path(slint::ModelRc::new(slint::VecModel::from(options)));
    bar.set_back(true);
    bar.set_home_button(true);
}

/// The data and configuration folders of the tests' own, never the user's: the shell
/// keeps the Setlist's state and reads the user's choices there. Set once, before any
/// test reads them.
pub fn own_folders() {
    static FOLDERS: std::sync::Once = std::sync::Once::new();
    FOLDERS.call_once(|| {
        // Folders already given (ui/target/test.sh gives the worktree's own) are kept.
        if std::env::var_os("OSCAIRN_DATA_HOME").is_none() || std::env::var_os("OSCAIRN_CONFIG_HOME").is_none() {
            let root = std::env::temp_dir().join(format!("oscairn-ui-tests-{}", std::process::id()));
            std::env::set_var("OSCAIRN_DATA_HOME", root.join("data"));
            std::env::set_var("OSCAIRN_CONFIG_HOME", root.join("config"));
        }
    });
}

/// A rectangle in the window's pixels: x, y, width, height.
pub type Rect = (i32, i32, i32, i32);

pub struct Screen {
    pub ui: Shell,
    window: Rc<MinimalSoftwareWindow>,
    pub pixels: Vec<Rgb8Pixel>,
    /// The window's size in physical pixels.
    pub w: usize,
    pub h: usize,
    /// The scale set on the window (1.0 unless a test raised it).
    pub scale: f32,
    /// The pixels the last frame repainted (the sum of the renderer's rectangles, not their bounding box).
    pub painted: usize,
}

impl Screen {
    pub fn new() -> Screen {
        Screen::sized(W, H)
    }

    /// A window of `w` x `h` physical pixels (a desktop window's, say).
    pub fn sized(w: usize, h: usize) -> Screen {
        own_folders();
        let _ = slint::platform::set_platform(Box::new(Headless)); // once per test thread
        let ui = Shell::new().unwrap();
        theme::attach(&ui);
        let window = WINDOW.with(|w| w.borrow_mut().take()).unwrap();
        window.set_size(PhysicalSize::new(w as u32, h as u32));
        ui.show().unwrap();
        Screen { ui, window, pixels: vec![Rgb8Pixel::default(); w * h], w, h, scale: 1.0, painted: 0 }
    }

    /// The picture of a window the shell made itself (an app's window, windows.rs), the last one made, at `w` x `h`.
    pub fn adopt(ui: Shell, w: usize, h: usize) -> Screen {
        let window = WINDOW.with(|w| w.borrow_mut().take()).expect("a window made since the last was adopted");
        window.set_size(PhysicalSize::new(w as u32, h as u32));
        Screen { ui, window, pixels: vec![Rgb8Pixel::default(); w * h], w, h, scale: 1.0, painted: 0 }
    }

    /// Renders what changed since the last frame: the bounding box of what was repainted, None for nothing.
    pub fn frame(&mut self) -> Option<Rect> {
        slint::platform::update_timers_and_animations();
        let mut repainted = None;
        self.window.draw_if_needed(|renderer| {
            let region = renderer.render(&mut self.pixels, self.w);
            self.painted = region.iter().map(|(_, size)| size.width as usize * size.height as usize).sum();
            let (o, s) = (region.bounding_box_origin(), region.bounding_box_size());
            repainted = (s.width > 0 && s.height > 0).then_some((o.x, o.y, s.width as i32, s.height as i32));
        });
        repainted
    }

    /// The whole window drawn as a device with a turned panel draws it (rotated a quarter to the right, the FANTOM-07's
    /// `rotation` 90), turned back to compare with `pixels`, which a desktop window draws.
    pub fn turned(&mut self) -> Vec<Rgb8Pixel> {
        use slint::platform::software_renderer::RenderingRotation;
        let (w, h) = (self.w, self.h);
        let mut buffer = vec![Rgb8Pixel::default(); w * h];
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            renderer.set_rendering_rotation(RenderingRotation::Rotate90);
            renderer.render(&mut buffer, h);
            // The next frame is a desktop's again, whole.
            renderer.set_rendering_rotation(RenderingRotation::NoRotation);
            renderer.render(&mut self.pixels, w);
            renderer.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
        });
        (0..w * h).map(|i| buffer[(i % w) * h + (h - 1 - i / w)]).collect()
    }

    /// Whether something on the screen animates, as of its last frame (the platform would ask for the next one).
    pub fn animating(&self) -> bool {
        self.ui.window().has_active_animations()
    }

    /// The window as a PPM picture in target/screens/NAME.ppm.
    pub fn save(&self, name: &str) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/screens");
        std::fs::create_dir_all(&dir).unwrap();
        let mut ppm = format!("P6 {} {} 255\n", self.w, self.h).into_bytes();
        ppm.extend(self.pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(dir.join(format!("{name}.ppm")), ppm).unwrap();
    }

    /// The resource section's rectangle in the window (the top bar is at the window's top left).
    pub fn resources(&self) -> Rect {
        let ui = &self.ui;
        (ui.get_resources_x() as i32, 0, ui.get_resources_width().ceil() as i32, 48)
    }
}

thread_local! { static FIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// For a test that draws pictures: the lists keep the rows and panel lines the window really holds,
/// as the shell shows them, instead of the whole list (what `tall` gives the logic tests).
pub fn fit_to_window() {
    FIT.with(|f| f.set(true));
}

/// A list screen's logic tests see every row at once; a picture test (`fit_to_window`) does not.
pub fn tall(ui: &Shell) {
    if !FIT.with(|f| f.get()) {
        ui.global::<crate::PartState>().set_rows_per_view(30);
        ui.global::<crate::PartState>().set_rows_view(30000);
        ui.global::<crate::PartState>().set_info_per_view(30);
    }
}

/// The picture again at the FANTOM-07's scale (1.55, which the shell sets from the profile): the same
/// window of 1280x720 pixels holds fewer, larger rows. Saved as NAME@1.55.png; the scale goes back.
/// `refresh` shows the screen again, as the shell does when the window's size changes.
pub fn at_fantom_scale(s: &mut Screen, name: &str, refresh: impl FnOnce()) {
    s.set_scale(1.55);
    let mut drawn = s.frame().is_some(); // the screen's own count of rows that fit follows the scale
    refresh();
    drawn |= s.frame().is_some();
    assert!(drawn, "{name}: drawn at 1.55");
    png(s, &format!("{name}@1.55"));
    s.set_scale(1.0);
    s.frame();
}

impl Screen {
    /// The window `w` x `h` physical pixels (a device's screen, a desktop window).
    pub fn resize(&mut self, w: usize, h: usize) {
        // The same size keeps its picture: the renderer repaints only what changed, so a blank buffer would stay black.
        if (w, h) == (self.w, self.h) {
            return;
        }
        self.w = w;
        self.h = h;
        self.pixels = vec![Rgb8Pixel::default(); w * h];
        self.window.set_size(PhysicalSize::new(w as u32, h as u32));
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        self.ui.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: scale });
        self.window.set_size(PhysicalSize::new(self.w as u32, self.h as u32));
    }
}

/// True when `inner` lies within `outer`.
pub fn within(inner: Rect, outer: Rect) -> bool {
    inner.0 >= outer.0 && inner.1 >= outer.1 && inner.0 + inner.2 <= outer.0 + outer.2 && inner.1 + inner.3 <= outer.1 + outer.3
}

/// The config files the tests share and one of them rewrites (routing-view.txt, control-popup.txt): whoever reads or writes
/// one holds this.
static ROUTING_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The pixels outside `r` that differ between two frames.
fn changed_outside(a: &[Rgb8Pixel], b: &[Rgb8Pixel], r: Rect) -> usize {
    (0..W * H).filter(|&i| !within(((i % W) as i32, (i / W) as i32, 1, 1), r) && a[i] != b[i]).count()
}

fn settings(ui: &Shell, cpu: Show, ram: Show) {
    shell::show_settings(ui, MeterSettings { cpu, ram });
}

// A text that stood still while others changed still follows its property (issue #829): Slint's store of shaped texts let go of
// the ones not drawn lately past 1024 reshapes, and with them of what tells the renderer the text changed. The message line
// under a list then kept its old words until the window was resized (ui/vendor/README.md, the software renderer's patch).
#[test]
fn a_text_that_stood_still_repaints_after_many_others_changed() {
    let mut s = Screen::new();
    let ui = s.ui.clone_strong();
    ui.set_screen(5);
    let part = ui.global::<crate::PartState>();
    part.set_message("Before".into());
    s.frame();
    s.frame();
    let bar = ui.global::<Bar>();
    bar.set_cpu_known(true);
    for i in 0..2500 {
        bar.set_cpu(i % 90 + 10); // the percent's text, a frame each
        s.frame();
    }
    assert_eq!(s.frame(), None, "at rest");
    let before = s.pixels.clone();
    part.set_message("Stored".into());
    let drawn = s.frame().expect("the new message is drawn");
    assert!(s.pixels != before && drawn.1 > s.h as i32 / 2, "the line under the list changed: {drawn:?}");
}

// For each of the four values the profile's topBar can carry, the top bar shows or hides the
// bar and the percent exactly as it says (both, only the bar, only the percent, or neither).
#[test]
fn the_meters_show_what_their_setting_says() {
    for cpu in [Show::None, Show::Bar, Show::Percent, Show::Both] {
        let s = Screen::new();
        settings(&s.ui, cpu, Show::Both);
        let bar = s.ui.global::<Bar>();
        assert_eq!(bar.get_cpu_bar(), cpu.bar(), "{cpu:?}: the bar");
        assert_eq!(bar.get_cpu_percent(), cpu.percent(), "{cpu:?}: the percent");
    }
    for ram in [Show::None, Show::Bar, Show::Percent, Show::Both] {
        let s = Screen::new();
        settings(&s.ui, Show::Both, ram);
        let bar = s.ui.global::<Bar>();
        assert_eq!(bar.get_ram_bar(), ram.bar(), "{ram:?}: the bar");
        assert_eq!(bar.get_ram_percent(), ram.percent(), "{ram:?}: the percent");
    }
    // A profile that says nothing keeps today's look: both.
    let s = Screen::new();
    settings(&s.ui, Show::Both, Show::Both);
    let bar = s.ui.global::<Bar>();
    assert!(bar.get_cpu_bar() && bar.get_cpu_percent() && bar.get_ram_bar() && bar.get_ram_percent());
}

// Main feeds the profile's `screens[].topBar` through `settings::top_bar` (the user's
// top-bar.json over it) into `show_settings`. A profile that asks for a bar only on the CPU and
// nothing on the RAM is shown exactly so, and the default main used to pass would have shown both.
#[test]
fn profile_top_bar_reaches_the_bar() {
    // The screen points OSCAIRN_CONFIG_HOME at the tests' empty config (no top-bar.json): the user
    // has not chosen, so the profile's meters stand. A bar-only/none profile is shown exactly so,
    // and the default main used to pass would have shown both.
    let s = Screen::new();
    let profile = crate::profile::Profile::parse(r#"{"format":"oscairn.profile","screens":[{"topBar":{"cpu":"bar","ram":"none"}}]}"#).unwrap();
    let fed = crate::settings::top_bar(profile.top_bar);
    assert_eq!(fed, MeterSettings { cpu: Show::Bar, ram: Show::None }, "no user file: the profile's meters");
    assert_ne!(fed, MeterSettings::default(), "the default main passed would not show bar-only");
    settings(&s.ui, fed.cpu, fed.ram);
    let bar = s.ui.global::<Bar>();
    assert!(bar.get_cpu_bar() && !bar.get_cpu_percent(), "CPU is bar only");
    assert!(!bar.get_ram_bar() && !bar.get_ram_percent(), "RAM is hidden");
}

fn meters(ui: &Shell, cpu: i32, ram: i32) {
    let bar = ui.global::<Bar>();
    bar.set_cpu(cpu);
    bar.set_cpu_known(true);
    bar.set_ram(ram);
    bar.set_ram_known(true);
}

// The resource section's width depends on what it shows, never on the figures: with "1%" and
// "100%", tempos from 5 to 999.9 and a very long Performance name, neither it nor the tempo
// beside it moves, for every one of the sixteen settings.
#[test]
fn resource_section_has_a_fixed_width() {
    fixed_width(Screen::new(), "topbar");
}

// The same with a theme of extreme colors, the largest font scale and the roomiest spacing.
#[test]
fn resource_section_has_a_fixed_width_with_a_larger_font() {
    let s = Screen::new();
    theme::apply(&s.ui, &odd_theme());
    fixed_width(s, "topbar-odd");
}

fn fixed_width(mut s: Screen, pictures: &str) {
    let all = [Show::None, Show::Bar, Show::Percent, Show::Both];
    for cpu in all {
        for ram in all {
            settings(&s.ui, cpu, ram);
            let mut seen = Vec::new();
            for (c, r, tempo, name) in [(1, 100, "5.0 BPM", "A"), (100, 1, "999.9 BPM", &*"Very long Performance name ".repeat(12)), (42, 7, "120.0 BPM", "")] {
                meters(&s.ui, c, r);
                let bar = s.ui.global::<Bar>();
                bar.set_tempo(tempo.into());
                bar.set_performance(name.into());
                bar.set_scene("Chorus with a long name".into());
                s.frame();
                seen.push((s.ui.get_resources_x(), s.ui.get_resources_width(), s.ui.get_tempo_x()));
            }
            assert!(seen.windows(2).all(|w| w[0] == w[1]), "{cpu:?}/{ram:?}: {seen:?}");
            assert_eq!(seen[0].1 == 0., cpu == Show::None && ram == Show::None, "{cpu:?}/{ram:?}: no room only when it shows nothing");
            let right = 10. * s.ui.global::<crate::Theme>().get_spacing(); // the bar's right padding
            assert!((seen[0].0 + seen[0].1 + right - W as f32).abs() < 0.01, "{cpu:?}/{ram:?}: at the right edge");
            s.save(&format!("{pictures}-{cpu:?}-{ram:?}").to_lowercase());
        }
    }
}

// A meter update repaints its own digits and bar, inside the resource section, and no pixel
// outside it changes. At rest, and for a value set again unchanged, nothing is drawn.
#[test]
fn a_meter_update_repaints_only_the_resource_section() {
    let mut s = Screen::new();
    settings(&s.ui, Show::Both, Show::Both);
    s.ui.global::<Bar>().set_performance("Strings".into());
    s.ui.global::<Bar>().set_tempo("120.0 BPM".into());
    meters(&s.ui, 1, 30);
    s.frame();
    assert_eq!(s.frame(), None, "at rest");
    let section = s.resources();
    for (cpu, ram) in [(100, 30), (100, 31), (7, 31), (88, 95)] {
        let before = s.pixels.clone();
        meters(&s.ui, cpu, ram);
        let repainted = s.frame().expect("a change draws");
        assert!(within(repainted, section), "{cpu}/{ram}: repainted {repainted:?}, the section is {section:?}");
        assert_eq!(changed_outside(&before, &s.pixels, section), 0);
        meters(&s.ui, cpu, ram);
        assert_eq!(s.frame(), None, "{cpu}/{ram} set again");
    }
    s.save("topbar-updated");
}

/// The shell against a fake engine on a socket: the client's events come back to this thread
/// through a channel, as the event loop brings them in the program.
struct Fixture {
    screen: Screen,
    engine: FakeEngine,
    events: mpsc::Receiver<Event<Request>>,
    _listener: UnixListener,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        Fixture::on(name, Some("fantom-07"))
    }

    /// The shell on a profile (a built-in's id; none: a computer's).
    fn on(name: &str, profile: Option<&str>) -> Fixture {
        // The shell reads routing-view.txt and control-popup.txt as it starts; a test that rewrites one (and puts it back)
        // holds this meanwhile.
        let _shared_file = ROUTING_FILE.lock().unwrap_or_else(|e| e.into_inner());
        Fixture::on_held(name, profile)
    }

    /// As `on`, for a test that already holds `ROUTING_FILE` while it rewrites a file the shell reads as it starts.
    fn on_held(name: &str, profile: Option<&str>) -> Fixture {
        Fixture::with(name, &crate::profile::Profile::load(profile).unwrap())
    }

    /// The shell on a profile no built-in is.
    fn with(name: &str, profile: &crate::profile::Profile) -> Fixture {
        let screen = Screen::new();
        let path = std::env::temp_dir().join(format!("oscairn-ui-shell-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, events) = mpsc::channel();
        shell::start(0, &screen.ui, path, profile, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        let engine = FakeEngine::new(listener.accept().unwrap().0);
        Fixture { screen, engine, events, _listener: listener }
    }

    /// Answers what the shell asked on connecting, up to and including performance.reopen (which an engine answers at once;
    /// unanswered it is a load running, and the top bar shows it): for a test that wants the screen at rest.
    fn reopened(&mut self) {
        loop {
            let request = self.engine.request();
            let reopen = request["method"] == "performance.reopen";
            self.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": if reopen { json!({"notice": ""}) } else { json!({"accepted": true}) }})));
            self.pump();
            if reopen {
                break;
            }
        }
    }

    /// Hands the shell the client's next event.
    fn pump(&mut self) {
        shell::dispatch(self.events.recv_timeout(WAIT).unwrap());
    }

    /// Hands the shell every event already delivered, so the next act runs on a settled screen.
    fn drain(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            shell::dispatch(event);
        }
    }

    /// The next request, answered with `result`.
    fn answer(&mut self, method: &str, result: serde_json::Value) {
        let mut request = self.engine.request();
        // What the shell tells the engine of what the screen shows (lists, the knob row's part and page) is not what a test waits for.
        // (and the plugin packages installed, which Home's Library line counts, and what is auditioned)
        while ["controllers.view", "packages.installed", "audition.get", "plugins.compatibilityReport"].contains(&request["method"].as_str().unwrap_or_default()) && request["method"] != method {
            self.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": {"accepted": true}})));
            self.pump();
            request = self.engine.request();
        }
        assert_eq!(request["method"], method);
        self.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})));
        self.pump();
    }
}

// What the shell asks the engine and how the answers reach the top bar; a status sooner than
// half a second after the last moves nothing; a lost engine is said.
#[test]
fn the_top_bar_follows_the_engine() {
    let mut f = Fixture::new("topbar");
    f.engine.answer(); // session.hello
    f.pump();
    // controls.changed too: the control popup (issue #513) is on by default.
    assert_eq!(f.engine.request()["params"]["topics"], json!(["status", "graph.changed", "controllers", "record", "transport", "controls.changed"]));
    let shell = f.engine.request();
    assert!(shell["method"] == "memory.shell" && shell["params"]["bytes"].as_u64().unwrap() > 1 << 20, "its own memory: {shell}");
    f.answer("performance.reopen", json!({"notice": ""}));
    f.answer("performance.info", json!({"name": "Grand Piano", "unsaved": false}));
    f.answer("graph.get", json!({"scene": 1, "scenes": [{"id": 1, "name": "Verse"}]}));
    f.answer("library.query", json!({"items": [], "total": 24}));
    f.answer("library.query", json!({"items": [], "total": 1}));
    f.answer("library.query", json!({"items": [], "total": 0})); // the Setlist's setlists
    f.answer("library.query", json!({"items": [], "total": 0})); // and Performances
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.42, "audioDevice": "null"}})));
    f.pump();
    f.answer("record.get", json!({"takes": []}));
    f.answer("memory.state", json!({"systemAvailable": 496u64 << 20, "device": 0}));
    f.answer("transport.get", json!({"tempo": 96.5, "playing": false}));
    let bar = f.screen.ui.global::<Bar>();
    assert_eq!((bar.get_performance().as_str(), bar.get_scene().as_str(), bar.get_tempo().as_str()), ("Grand Piano", "Verse", "96.5 BPM"));
    assert_eq!((bar.get_cpu(), bar.get_cpu_known(), bar.get_ram(), bar.get_ram_known(), bar.get_ram_level()), (42, true, 50, true, 0));
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.95}})));
    f.pump();
    assert_eq!(f.screen.ui.global::<Bar>().get_cpu(), 42, "within half a second of the last: not shown");
    let lines: Vec<String> = f.screen.ui.global::<HomeState>().get_tiles().iter().map(|t| t.line.to_string()).collect();
    assert_eq!(lines, ["Grand Piano: play or edit it", "24 Performances · 1 Sound", "Songs in order, for the stage", "Takes and captures", "No audio device (--audio null)"]);
    f.screen.frame();
    f.screen.save("topbar-engine");
    shell::wait_limits(std::time::Duration::from_secs(30), std::time::Duration::from_millis(300));
    f.engine.writer.shutdown(std::net::Shutdown::Both).unwrap();
    f.pump(); // the subscribe and memory.shell still out, failed
    f.pump();
    f.pump();
    // During the reconnect grace window (#1007): calm chip, no red fault banner yet.
    assert_eq!(f.screen.ui.get_engine().as_str(), "", "no red banner during reconnect grace");
    assert_eq!(f.screen.ui.global::<Bar>().get_loading().as_str(), "Reconnecting…");
    std::thread::sleep(std::time::Duration::from_millis(500));
    slint::platform::update_timers_and_animations();
    assert!(f.screen.ui.get_engine().starts_with("Lost contact with the sound engine"), "{}", f.screen.ui.get_engine());
}

// A performance instrument's UI costs nothing when nothing changes: a status that says what the last said (the load
// as the whole percent the bar shows, the rest identical) asks the engine nothing and draws no frame; one that changed
// asks for the meters; the first of a connection reads the takes.
#[test]
fn an_unchanged_status_costs_no_request_and_no_frame() {
    let mut f = Fixture::new("idle");
    f.engine.answer(); // session.hello
    f.pump();
    f.serve(11, &json!({}));
    let status = |f: &mut Fixture, load: f64| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": load, "audioDevice": "null", "sampleRate": 48000}})));
        f.pump();
    };
    status(&mut f, 0.042);
    f.answer("record.get", json!({"takes": []})); // a first status asks for the takes and the meters
    f.answer("memory.state", json!({"systemAvailable": 496u64 << 20, "device": 0}));
    f.answer("transport.get", json!({"tempo": 120, "playing": false}));
    f.screen.frame();
    f.screen.frame();
    assert_eq!(f.screen.frame(), None, "at rest");
    // Twenty more, the load wobbling inside the same whole percent: no request, no frame.
    for i in 0..20 {
        status(&mut f, 0.0420 + 0.0001 * (i % 4) as f64);
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    assert!(f.engine.try_request(std::time::Duration::from_millis(700)).is_none(), "an unchanged status asked for something");
    assert_eq!(f.screen.frame(), None, "an unchanged status drew a frame");
    // A changed load moves the bar's figure and asks nothing (the status carries it).
    status(&mut f, 0.5);
    assert!(f.engine.try_request(std::time::Duration::from_millis(900)).is_none(), "a changed load asked for something");
    assert_eq!(f.screen.ui.global::<Bar>().get_cpu(), 50);
    // Something else changed in it (the engine's figures that move every time do not count): RAM and the tempo are read.
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.5, "audioDevice": "other", "sampleRate": 48000, "workers": [{"cpu": 1.0, "memory": 3u64 << 20}]}})));
    f.pump();
    let r = f.engine.try_request(std::time::Duration::from_secs(2)).expect("a changed status asks for the meters");
    assert_eq!(r["method"], "memory.state");
}

// A plugin that failed (a Performance opened with one that refused its state, #331) is named in the banner under the bar
// (#68) until the Parts list, which says why, is opened, or the plugin plays again; looked at, it is not said again.
#[test]
fn a_failed_plugin_is_named_in_the_banner_until_the_parts_list_is_opened() {
    let mut f = Fixture::new("failed-part");
    f.engine.answer(); // session.hello
    f.pump();
    f.serve(11, &json!({}));
    let status = |f: &mut Fixture, failures: serde_json::Value| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.1, "audioDevice": "null", "failures": failures}})));
        f.pump();
    };
    let banner = |f: &Fixture| f.screen.ui.get_engine().to_string();
    let rhodes = json!([{"node": 4, "name": "Rhodes", "reason": "org.kick.rhodes 1.0 refused its saved state (Plugin rejected state); its place and saved state are kept"}]);
    status(&mut f, json!([]));
    assert_eq!(banner(&f), "");
    status(&mut f, rhodes.clone());
    assert_eq!(banner(&f), "Rhodes is silent. The Parts list says why.");
    status(&mut f, json!([{"node": 4, "name": "Rhodes", "reason": "x"}, {"node": 5, "name": "Bass", "reason": "y"}]));
    assert_eq!(banner(&f), "Rhodes, Bass are silent. The Parts list says why.");
    status(&mut f, rhodes.clone());
    assert_eq!(banner(&f), "Rhodes is silent. The Parts list says why.", "the bass plays again");
    // Without touch: quick settings, whose first row it is.
    shell::act(Action::Move { pane: Some(2), by: 1 });
    shell::act(Action::End(1));
    shell::act(Action::Confirm(None));
    shell::act(Action::Confirm(None));
    assert_eq!((f.screen.ui.get_screen(), banner(&f)), (shell::Screen::Parts as i32, String::new()), "the Parts list, and nothing more to say");
    shell::goto(shell::Screen::Home);
    status(&mut f, json!([{"node": 4, "name": "Rhodes", "reason": "z"}]));
    assert_eq!(banner(&f), "", "the same failure is not said again");
    // It fails again after it played: said again, and a touch on the banner is the way too.
    status(&mut f, json!([]));
    status(&mut f, rhodes);
    assert_ne!(banner(&f), "");
    f.screen.ui.invoke_engine_tapped();
    assert_eq!((f.screen.ui.get_screen(), banner(&f)), (shell::Screen::Parts as i32, String::new()));
}

// Issue #26 item 4: the Settings tile's status line on Home is a plain short line (the engine's
// rate), never the raw device text the engine reports as the audio device.
#[test]
fn the_settings_tiles_status_is_a_plain_line() {
    let mut f = Fixture::new("settings-plain-line");
    f.engine.answer(); // session.hello
    f.pump();
    f.serve(11, &json!({})); // the connection's setup, answered as a quiet engine would
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.42, "audioDevice": "hw:0,0", "sampleRate": 48000}})));
    f.pump();
    f.answer("record.get", json!({"takes": []})); // a first status asks for the takes and the meters
    f.answer("memory.state", json!({"systemAvailable": 496u64 << 20, "device": 0}));
    f.answer("transport.get", json!({"tempo": 120, "playing": false}));
    let tiles: Vec<(String, String)> = f.screen.ui.global::<HomeState>().get_tiles().iter().map(|t| (t.name.to_string(), t.line.to_string())).collect();
    let settings = tiles.iter().find(|t| t.0 == "Settings").unwrap_or_else(|| panic!("a Settings tile: {tiles:?}"));
    assert_eq!(settings.1, "Audio: 48 kHz", "the Settings tile's plain line: {tiles:?}");
}

// Home at rest costs nothing: shown, nothing changing, ticks of the event loop ask the engine nothing and draw no
// frame (docs/rust-ui.md: idle means zero requests and zero redraws).
#[test]
fn home_idle_costs_no_request_and_no_frame() {
    let mut f = Fixture::new("home-idle");
    f.engine.answer(); // session.hello
    f.pump();
    f.serve(11, &json!({})); // the connection's setup, answered as a quiet engine would
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.42, "audioDevice": "null"}})));
    f.pump();
    f.answer("record.get", json!({"takes": []})); // a first status asks for the takes and the meters
    f.answer("memory.state", json!({"systemAvailable": 496u64 << 20, "device": 0}));
    f.answer("transport.get", json!({"tempo": 120, "playing": false}));
    f.screen.frame();
    f.screen.frame();
    assert_eq!(f.screen.frame(), None, "at rest");
    // Twenty ticks with nothing changing: no request, no frame.
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(3));
        slint::platform::update_timers_and_animations();
        assert_eq!(f.screen.frame(), None, "a tick drew a frame");
    }
    assert!(f.engine.try_request(std::time::Duration::from_millis(700)).is_none(), "a tick asked the engine something");
}

// A take recording is said in the top bar (every screen, once: Play adds no mark of its own), with the time it has run,
// as the JUCE record buttons say it: record.takes read with the first status of a connection (a take may be
// running already), then each `record` notification (a take's state or time changed: the engine sends them at most
// ten a second, none at rest), and gone when the take ends or the engine is lost.
#[test]
fn a_take_recording_is_shown_in_the_top_bar_once() {
    let mut f = Fixture::new("record");
    f.engine.answer(); // session.hello
    f.pump();
    f.serve(11, &json!({}));
    let status = |f: &mut Fixture| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.1}})));
        f.pump();
    };
    let state = |f: &Fixture| {
        let bar = f.screen.ui.global::<Bar>();
        (bar.get_recording(), bar.get_recording_time().to_string(), bar.get_recording_behind())
    };
    assert_eq!(state(&f), (false, String::new(), false), "nothing recording until the engine says so");
    status(&mut f);
    f.answer("record.get", json!({"takes": [{"take": 1, "state": "done", "frames": 96000, "sampleRate": 48000}, {"take": 2, "state": "recording", "frames": 48000 * 67, "sampleRate": 48000, "behind": false}]}));
    f.answer("memory.state", json!({"systemAvailable": 496u64 << 20, "device": 0}));
    f.answer("transport.get", json!({"tempo": 120, "playing": false}));
    assert_eq!(state(&f), (true, "1:07".into(), false));
    f.screen.frame();
    f.screen.save("topbar-recording");
    png(&f.screen, "topbar-recording");
    // The take's time moves with the engine's `record` notifications; a status asks nothing about takes.
    let record = |f: &mut Fixture, takes: serde_json::Value| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "record", "params": {"takes": takes}})));
        f.pump();
    };
    record(&mut f, json!([{"take": 2, "state": "recording", "frames": 48000 * 68, "sampleRate": 48000, "behind": true}]));
    assert_eq!(state(&f), (true, "1:08".into(), true));
    // On Play the top bar says it and the footer does not: the bottom of Play looks the same without a take.
    f.screen.ui.global::<HomeState>().invoke_tapped(0);
    assert_eq!(f.screen.ui.get_screen(), 3);
    f.screen.frame();
    png(&f.screen, "play-recording");
    shot(&f.screen, "play-recording");
    let footer = |s: &Screen| s.pixels[(H - 60) * W..].to_vec();
    let with_take = footer(&f.screen);
    // The take ends: the mark goes.
    record(&mut f, json!([{"take": 2, "state": "done", "frames": 48000 * 70, "sampleRate": 48000}]));
    assert_eq!(state(&f), (false, String::new(), false));
    f.screen.frame();
    assert!(footer(&f.screen) == with_take, "Play's footer carries no recording mark");
}

/// Home's tile `n` in the window, as home.slint lays it out (margin 6, gap 4, 120 tall).
fn tile(s: &Screen, n: i32) -> Rect {
    let columns = s.ui.get_home_columns();
    let width = (W as i32 - 12 - (columns - 1) * 4) / columns;
    (6 + (n % columns) * (width + 4), 48 + 6 + (n / columns) * 124, width + 1, 120)
}

// Home: the profile's apps; keys, the panel's roles and taps move the cursor, a move repaints
// the two tiles it leaves and reaches, nothing opens until confirmed.
#[test]
fn home_moves_by_keys_panel_and_touch() {
    let mut f = Fixture::new("home");
    f.engine.answer(); // session.hello
    f.pump();
    f.reopened();
    let s = &mut f.screen;
    let names: Vec<String> = s.ui.global::<HomeState>().get_tiles().iter().map(|t| t.name.to_string()).collect();
    assert_eq!(names, ["Performance", "Library", "Setlist", "Recordings", "Settings"]);
    s.frame();
    s.save("home");
    assert_eq!(s.frame(), None, "at rest");
    let key = |s: &Screen, k: slint::platform::Key| s.ui.invoke_key(slint::SharedString::from(k));
    let cursor = |s: &Screen| s.ui.global::<HomeState>().get_tiles().iter().position(|t| t.cursor);
    assert!(key(s, slint::platform::Key::RightArrow));
    assert_eq!(cursor(s), Some(0), "the first move shows the cursor on the first tile");
    s.frame();
    assert!(key(s, slint::platform::Key::RightArrow));
    let repainted = s.frame().unwrap();
    let (a, b) = (tile(s, 0), tile(s, 1));
    assert!(within(repainted, (a.0, a.1, b.0 + b.2 - a.0, a.3)), "a move repainted {repainted:?}: tiles 0 and 1 are {a:?} {b:?}");
    assert_eq!((cursor(s), s.ui.get_screen()), (Some(1), 0), "moved, nothing opened");
    // The panel, through the engine's navigation totals: the first a baseline, then the VALUE
    // dial two steps on (the pane last touched), then one back and ENTER.
    let s = &mut f.screen;
    let _ = s;
    let navigation = |f: &mut Fixture, n: serde_json::Value| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"part": 0, "lists": true, "navigation": n}})));
        f.pump();
    };
    navigation(&mut f, json!({"move": 10, "confirm": 5}));
    navigation(&mut f, json!({"move": 12, "confirm": 5}));
    assert_eq!(cursor(&f.screen), Some(3));
    navigation(&mut f, json!({"move": 11, "confirm": 6}));
    let s = &mut f.screen;
    assert_eq!((s.ui.get_screen(), title(&s.ui).as_str(), s.ui.global::<Bar>().get_home_button(), s.ui.global::<Bar>().get_back()), (1, "Setlist", true, true));
    assert!(key(s, slint::platform::Key::Escape), "Cancel goes Home");
    assert_eq!((s.ui.get_screen(), cursor(s)), (0, None), "the cursor dropped with its screen");
}

// Home walked with panel moves only (no touch): every action it offers reached and held to a real
// effect, counted from its own models, never hard-coded. The bar's Record and Capture (Home's own
// bar actions, reached by the third list pane `move:2`) each pressed to the request it sends —
// Record `record.start` with no parameters, Capture `record.start` naming the Performance and the
// seconds the buffer keeps. Then every tile the screen's own tiles model declares: the cursor
// moves to it and Confirm opens the screen at that tile (Performance → Play, Setlist, the Rust
// Library and Settings), each tile left back on Home by Cancel (EXIT is Back in one step).
// Nothing switches until the press.
#[test]
fn home_walked_with_panel_moves_only() {
    let mut f = Fixture::new("home-walk");
    f.engine.answer(); // session.hello
    f.pump();
    // A status, so the bar knows what Capture keeps (record.get's retro): 30 s, as on a device.
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": {"cpuLoad": 0.42, "audioDevice": "null"}})));
    f.pump();
    let ui = f.screen.ui.clone_strong();
    // A quiet engine: every request out is answered until none comes for a moment.
    let settle = |f: &mut Fixture| {
        let mut quiet = 0;
        while quiet < 5 {
            slint::platform::update_timers_and_animations();
            let Some(r) = f.engine.try_request(std::time::Duration::from_millis(120)) else {
                quiet += 1;
                continue;
            };
            quiet = 0;
            let result = match r["method"].as_str().unwrap_or_default() {
                "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
                "graph.get" => json!({"scene": 0, "scenes": [], "parts": [], "nodes": []}),
                "edit.history" => json!({"undo": "", "redo": ""}),
                "record.get" => json!({"recording": 0, "retro": {"seconds": 30}, "takes": []}),
                "session.status" => json!({"midiInputs": [], "midiOutputs": []}),
                "harmony.get" => json!({"key": {"root": 0, "scale": [0, 2, 4, 5, 7, 9, 11], "name": "Major"}, "parts": [], "scales": ["Major", "Minor"]}),
                "window.info" => json!({"available": false}),
                "presets.list" => json!({"presets": []}),
                "library.query" | "packages.installed" | "packages.preinstalled" => json!({"items": [], "total": 0}),
                "library.libraries" => json!({"libraries": []}),
                "parts.meters" => json!({"meters": []}),
                "memory.state" => json!({"systemAvailable": 496u64 << 20, "device": 0}),
                "transport.get" => json!({"tempo": 120, "playing": false}),
                _ => json!({}),
            };
            f.reply(&r, json!({"result": result}));
        }
    };
    settle(&mut f);
    assert!(f.screen.ui.get_screen() == 0, "the walk starts on Home");
    // The panel's navigation as the engine counts it, totals by key (the first read is a baseline).
    let mut total = std::collections::BTreeMap::<String, i64>::new();
    let mut nav = |f: &mut Fixture, key: &str, by: i64| {
        *total.entry(key.into()).or_default() += by;
        f.navigation(json!(total.clone()));
    };
    let ask = |f: &mut Fixture, what: &str| f.engine.try_request(std::time::Duration::from_secs(30)).unwrap_or_else(|| panic!("the shell sent no request: {what}"));
    nav(&mut f, "move:0", 0); // the first read is only a baseline
    // The bar on Home: every stop the bar itself declares. Reached by the third list pane (move:2),
    // pressed to the request it sends, the next stop after by one more move.
    let stops: Vec<String> = ui.global::<Bar>().get_actions().iter().map(|a| a.label.to_string()).collect();
    assert!(!stops.is_empty(), "Home's bar declares its own actions");
    nav(&mut f, "move:2", 1); // enter the bar, at the open apps
    assert!(ui.global::<Bar>().get_apps_cursor(), "the open apps are Home's bar's first stop");
    nav(&mut f, "move:2", 2); // over the shortcuts, Performance and Library
    for label in &stops {
        assert_eq!(f.screen.ui.get_screen(), 0, "still on Home for {label}");
        nav(&mut f, "move:2", 1); // on to the next stop
        assert!(ui.global::<crate::Theme>().get_bar_cursor(), "move:2 shows the bar's cursor on Home for {label}");
        nav(&mut f, "confirm", 1);
        let started = ask(&mut f, label);
        match label.as_str() {
            "Record" => assert_eq!((started["method"].as_str(), started["params"].clone()), (Some("record.start"), json!({})), "Record on Home starts a take with no parameters"),
            "Capture" => assert_eq!((started["method"].as_str(), started["params"]["name"].as_str(), started["params"]["from"]["secondsAgo"].as_f64()), (Some("record.start"), Some("Grand capture"), Some(30.0)), "Capture on Home saves the Performance's last 30 s"),
            _ => panic!("a Home bar stop the walk does not know: {label}"),
        }
        f.reply(&started, json!({"result": {}}));
        settle(&mut f);
    }
    nav(&mut f, "move:2", 5); // past the last stop: the cursor gives the bar back to the screen
    assert!(f.screen.ui.get_screen() == 0 && !ui.global::<crate::Theme>().get_bar_cursor(), "past the last stop the bar's cursor is gone and Home has it");
    // Every tile the screen's own tiles model declares, reached and confirmed; the Rust ones left
    // back on Home.
    let tiles: Vec<String> = ui.global::<HomeState>().get_tiles().iter().map(|t| t.name.to_string()).collect();
    let n = tiles.len();
    assert!(n > 0, "the screen declares its tiles");
    for (i, tile) in tiles.iter().enumerate() {
        assert_eq!(f.screen.ui.get_screen(), 0, "the cursor is back on Home before the next tile");
        nav(&mut f, "move:0", 1); // the first move shows the cursor on the first tile
        if i > 0 {
            nav(&mut f, "move:0", i as i64);
        }
        assert_eq!(ui.global::<HomeState>().get_tiles().iter().filter(|t| t.cursor).count(), 1, "one cursor, on the tile it moved to");
        nav(&mut f, "confirm", 1);
        settle(&mut f);
        let expect = match tile.as_str() {
            "Performance" => 3,
            "Library" => 13,
            "Setlist" => 1,
            "Settings" => 14,
            "Recordings" => 16,
            _ => panic!("a Home tile the walk does not know: {}", tile),
        };
        assert_eq!(f.screen.ui.get_screen(), expect, "the {} tile opens its screen", tile);
        nav(&mut f, "cancel", 1); // EXIT is Back, in one step from anywhere on a screen
        settle(&mut f);
        assert_eq!(f.screen.ui.get_screen(), 0, "back on Home from {}", tile);
    }
}

/// A theme read from a document, as a file would be: refused (a panic here) if the reference would refuse it.
fn theme_of(doc: serde_json::Value) -> theme::Loaded {
    let data = theme::ThemeData::parse(&doc.to_string()).expect("a theme the reference accepts");
    theme::Loaded { id: data.id.clone(), data, folder: None, regular: None, bold: None, refused: None }
}

/// A deliberately odd theme that is still a valid one: clashing colors, pill buttons, the largest
/// radius and nearly the largest type, outlined edges, soft shadows, cap sliders, folder tabs,
/// round marks, a filled row color, and the roomiest spacing (`joined_theme` is the other extreme:
/// sections with no gap, the tightest spacing).
pub fn odd_theme() -> theme::Loaded {
    theme_of(json!({"version": 7, "id": "odd", "name": "Odd", "fontScale": 1.39, "spacing": 1.6, "radius": 16,
        "font": {"regular": "fonts/Inter-Regular.ttf", "license": "fonts/OFL.txt"},
        "colors": {"background": "#000000", "surface": "#7A0070", "raised": "#006B6B", "border": "#FF8800", "text": "#FFFFFF", "muted": "#00FFFF", "accent": "#FFFF00",
                   "positive": "#FF00FF", "danger": "#00FF00", "warning": "#FF0000", "focus": "#0000FF"},
        "style": {"buttons": "pill", "edges": "outlined", "depth": "soft", "sliders": "cap", "tabs": "folder", "tabPlacement": "side", "marks": "round", "sections": "separate", "rows": "fill"},
        "wires": {"audio": "#FF0000", "notes": "#00FF00", "disabled": "#FFFFFF", "draining": "#0000FF", "unconnected": "#FFFF00", "control": "#FF00FF"}}))
}

/// The other extreme: square buttons, no radius, no edge, flat, filled sliders, segmented tabs,
/// sections joined edge to edge, the row color as a dot, a light theme with the smallest accepted type.
pub fn joined_theme() -> theme::Loaded {
    theme_of(json!({"version": 7, "id": "odd-joined", "name": "Odd joined", "fontScale": 0.9, "spacing": 0.6, "radius": 0,
        "font": {"regular": "fonts/Inter-Regular.ttf", "license": "fonts/OFL.txt"},
        "colors": {"background": "#F0E8D0", "surface": "#FFF8E0", "raised": "#E0D0A0", "border": "#806000", "text": "#201000", "muted": "#504020", "accent": "#0040C0",
                   "positive": "#006000", "danger": "#C00000"},
        "style": {"buttons": "rounded", "edges": "none", "depth": "flat", "sliders": "filled", "tabs": "segmented", "tabPlacement": "top", "marks": "square", "sections": "joined", "rows": "dot"},
        "wires": {"audio": "#0000FF", "notes": "#00FF00", "disabled": "#808080", "draining": "#FF8800", "unconnected": "#FF0000", "control": "#00FFFF"}}))
}

/// The built-in themes and the two odd ones: what every screen is drawn in.
/// The app's own default theme, as lib.rs applies it. A screen is made with the toolkit's defaults, whose eight operator
/// colors are all the accent: a picture of an operator view wants this (the layout pictures, fm_layout_check).
pub fn app_theme(s: &Screen) {
    theme::apply(&s.ui, &theme::chosen(&theme::Places::default(), crate::profile::THEMES[0].0, ""));
}

pub fn all_themes() -> Vec<theme::Loaded> {
    let mut loaded: Vec<theme::Loaded> = crate::profile::THEMES.iter().map(|(id, _)| theme::chosen(&theme::Places::default(), id, "")).collect();
    loaded.push(odd_theme());
    loaded.push(joined_theme());
    loaded
}

// Every built-in theme and the odd one show the top bar and Home; a switch repaints once, then
// nothing; a key a theme lacks is the default's.
#[test]
fn themes_switch_live_and_repaint_once() {
    let mut f = Fixture::new("themes");
    f.engine.answer(); // session.hello
    f.pump();
    f.answer("subscribe", json!({"accepted": true}));
    f.answer("memory.shell", json!({"accepted": true}));
    f.answer("performance.reopen", json!({"notice": ""})); // no busy line counting up meanwhile
    let s = &mut f.screen;
    meters(&s.ui, 42, 77);
    s.frame();
    for t in &all_themes() {
        theme::apply(&s.ui, t);
        assert!(s.frame().is_some(), "{}: repainted", t.id);
        assert_eq!(s.frame(), None, "{}: once", t.id);
        s.save(&format!("theme-{}", t.id));
        shot(s, &format!("home-{}", t.id));
    }
    let g = s.ui.global::<crate::Theme>();
    assert_eq!((g.get_font_scale(), g.get_spacing(), g.get_radius()), (0.9, 0.6, 0.), "the last theme applied");
    assert_eq!(g.get_focus(), slint::Color::from_rgb_u8(0x00, 0x40, 0xc0), "focus: the accent when the theme has none");
}

// Home, Play, Part, the Parts list and Routing at 1280x720 in the light theme: pictures in target/theme-shots, and
// checks that the screens are drawn in the light theme's colors — the background where nothing is
// drawn is the theme's, and no dark-only ink (a literal or a token without a light value) covers the
// screen: a dark theme's background would fail the dark-pixel bound, text in a dark theme's ink would
// fail the white-pixel bound on the light background.
#[test]
fn light_theme_renders_the_stage_screens() {
    let light = theme::chosen(&theme::Places::default(), "oscairn-light", "");
    let bg = light.data.ink("background");
    // Answers everything the shell asks until it is quiet, `graph` for graph.get.
    fn quiet(f: &mut Fixture, graph: &serde_json::Value) {
        for _ in 0..60 {
            let Some(request) = f.engine.try_request(WAIT) else { break };
            let result = match request["method"].as_str().unwrap() {
                "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
                "graph.get" => graph.clone(),
                "library.query" => json!({"items": [], "total": 0}),
                "edit.history" => json!({"undo": "", "redo": ""}),
                "performance.reopen" => json!({"notice": ""}),
                _ => json!({}),
            };
            f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})));
            f.pump();
        }
    }
    // The screen's picture: the share of pixels near the light background, near the dark theme's
    // text (#F6F8FA, the ink a dark-only literal would draw) and darker than 80/255 of luminance.
    let check = |s: &Screen, name: &str| {
        let g = s.ui.global::<crate::Theme>();
        assert_eq!(g.get_id(), "oscairn-light", "{name}: the theme applied");
        assert!(!g.get_dark(), "{name}: a light background");
        let near = |want: [u8; 3], tol: u8| {
            let mut count = 0u64;
            for p in &s.pixels {
                if p.r.abs_diff(want[0]) <= tol && p.g.abs_diff(want[1]) <= tol && p.b.abs_diff(want[2]) <= tol {
                    count += 1;
                }
            }
            count as f64 / s.pixels.len() as f64
        };
        let corner: [u8; 3] = [s.pixels[0].r, s.pixels[0].g, s.pixels[0].b];
        assert_eq!(corner, [bg.red(), bg.green(), bg.blue()], "{name}: the background where nothing is drawn");
        let dark_ink = near([0xF6, 0xF8, 0xFA], 2);
        // A dark-only literal ink fills whole glyphs (thousands of pixels); the few hundred scattered here are the
        // antialiased edges of white thumbs and on-accent text over the light background (the PART page has many, #531).
        assert!(dark_ink < 0.000_5, "{name}: {:.2}% of the screen in a dark theme's text color", dark_ink * 100.0);
        // The PART page's keyboard has black keys in every theme.
        let key = g.get_black_key().to_argb_u8();
        let dark = s.pixels.iter().filter(|p| (p.r, p.g, p.b) != (key.red, key.green, key.blue)).filter(|p| 0.2126 * f64::from(p.r) + 0.7152 * f64::from(p.g) + 0.0722 * f64::from(p.b) < 80.0).count();
        assert!(dark * 50 < s.pixels.len(), "{name}: the screen is mostly dark");
        shot(s, name);
    };
    // Home on the shell.
    let mut f = Fixture::new("light-home");
    f.engine.answer(); // session.hello
    f.pump();
    quiet(&mut f, &json!([]));
    theme::apply(&f.screen.ui, &light);
    f.screen.frame();
    check(&f.screen, "light-home");
    // Play on the shell.
    let mut f = Fixture::new("light-play");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(0); // Performance: Play
    quiet(&mut f, &play_graph());
    theme::apply(&f.screen.ui, &light);
    f.screen.frame();
    assert_eq!(f.screen.ui.get_screen(), 3, "Play");
    check(&f.screen, "light-play");
    // Part: the shell with Play, then a tap on the first part's name.
    let mut f = Fixture::new("light-part");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(0);
    quiet(&mut f, &part::part_graph());
    f.screen.ui.global::<crate::PlayState>().invoke_part_tapped(0);
    quiet(&mut f, &part::part_graph());
    theme::apply(&f.screen.ui, &light);
    f.screen.frame();
    assert_eq!(f.screen.ui.get_screen(), 7, "the PART page");
    check(&f.screen, "light-part");
    // Parts: the bar's Edit opens the Parts list.
    let mut f = Fixture::new("light-parts");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(0);
    quiet(&mut f, &parts::parts_graph());
    f.screen.ui.global::<Bar>().invoke_action(5); // Edit
    quiet(&mut f, &parts::parts_graph());
    theme::apply(&f.screen.ui, &light);
    f.screen.frame();
    assert_eq!(f.screen.ui.get_screen(), 9, "Parts");
    check(&f.screen, "light-parts");
    // Routing: the bar's Edit opens the Parts list, its Routing tool opens Routing.
    let mut f = Fixture::new("light-routing");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(0);
    quiet(&mut f, &part::part_graph());
    f.screen.ui.global::<Bar>().invoke_action(5); // Edit
    quiet(&mut f, &part::part_graph());
    f.screen.ui.global::<crate::PartsState>().invoke_tool(2); // Routing
    quiet(&mut f, &part::part_graph());
    theme::apply(&f.screen.ui, &light);
    f.screen.frame();
    assert_eq!(f.screen.ui.get_screen(), 12, "Routing");
    check(&f.screen, "light-routing");
    // Scene: the bar's Scene action on Play opens the scene's setup.
    let mut f = Fixture::new("light-scene");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(0);
    quiet(&mut f, &play_graph());
    f.screen.ui.global::<crate::Bar>().invoke_action(3); // Scene
    quiet(&mut f, &play_graph());
    theme::apply(&f.screen.ui, &light);
    f.screen.frame();
    assert_eq!(f.screen.ui.get_screen(), 8, "Scene");
    check(&f.screen, "light-scene");
}

impl Fixture {
    /// Answers the next `n` requests as a quiet engine would: setlists, Performances and a setlist
    /// from `content`, anything else `{}`.
    fn serve(&mut self, n: usize, content: &serde_json::Value) {
        for _ in 0..n {
            let request = self.engine.request();
            let method = request["method"].as_str().unwrap_or_default().to_string();
            let result = match method.as_str() {
                "library.query" if request["params"]["type"] == "oscairn.setlist" => json!({"items": content["setlists"], "total": 2}),
                "library.query" if request["params"]["limit"] == 1000 => json!({"items": content["performances"], "total": 40}),
                "library.query" => json!({"items": [], "total": 0}),
                "setlists.get" => json!({"setlist": content["setlist"]}),
                _ => json!({}),
            };
            self.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})));
            self.pump();
        }
    }

    fn reply(&mut self, request: &serde_json::Value, body: serde_json::Value) {
        let mut doc = json!({"jsonrpc": "2.0", "id": request["id"]});
        doc.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        self.engine.send(&format!("{doc}\n"));
        self.pump();
    }

    fn navigation(&mut self, n: serde_json::Value) {
        self.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"part": 0, "lists": true, "navigation": n}})));
        self.pump();
    }
}

// The Settings' Start page's choice (start.txt, tests/settings.rs's choosing_a_start_page_keeps_it): with it on the
// Setlist the shell opens to the Setlist after the splash; none chosen (Home) keeps today's start.
// Each choice is for this test's thread, so the shells of the tests that run beside it stay where
// they belong.
#[test]
fn the_shell_opens_to_the_start_page_setting() {
    crate::settings::test_start::set(Some(crate::settings::StartPage::Setlist));
    let f = Fixture::on("start-setlist", Some("fantom-07"));
    assert_eq!(f.screen.ui.get_screen(), 1, "with the choice on the Setlist, the shell opens to it");
    crate::settings::test_start::set(None);
    let f = Fixture::on("start-home", Some("fantom-07"));
    assert_eq!(f.screen.ui.get_screen(), 0, "with none chosen, it opens Home as before");
}

// The Setlist on the shell: two panes, E1 (pane 0) along the setlist bar and E6 (pane 1) or the
// dial through the slots; a view of slots at a time, the cursor past it turning a whole view; a
// slot opens only on Confirm or a tap; a slot chosen while one opens waits, the last chosen winning;
// a busy answer is tried again as the next; Cancel drops the cursor, then goes back.
#[test]
fn setlist_by_panes_pages_and_the_last_one_chosen() {
    let performances: Vec<_> = (0..40).map(|i| json!({"id": format!("p{i}"), "name": format!("Song {i}"), "color": "", "path": format!("/lib/p{i}")})).collect();
    let slots: Vec<_> = (0..30).map(|i| json!({"id": format!("p{i}"), "name": format!("Song {i}"), "color": "", "label": ""})).collect();
    let content = json!({
        "setlists": [{"id": "s1", "name": "Friday"}, {"id": "s2", "name": "Saturday"}],
        "performances": performances,
        "setlist": {"format": "oscairn.setlist", "version": 2, "info": {"id": "s1", "name": "Friday"}, "display": {"mode": "list"},
            "pages": [{"name": "Set 1", "slots": slots}, {"name": "Encore", "slots": [null, {"id": "p39", "name": "Song 39", "color": "#3366cc", "label": ""}]}]},
    });
    let mut f = Fixture::new("setlist");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(2); // Setlist
    // Everything asked on connecting answered: the shell's eight, the Setlist's three, then the setlist.
    f.serve(13, &content);
    f.screen.frame(); // the view settles: the line under a long bank takes its room
    let rows = |f: &Fixture| f.screen.ui.global::<SetlistState>().get_slots().iter().collect::<Vec<_>>();
    let per_view = f.screen.ui.global::<SetlistState>().get_slots_per_view() as usize;
    assert!(per_view >= 5, "a list view holds {per_view}");
    let made = (f.screen.ui.global::<SetlistState>().get_rows_view() as usize).div_ceil(1000); // the rows at least partly in view
    assert_eq!((rows(&f).len(), rows(&f)[0].title.as_str(), f.screen.ui.global::<SetlistState>().get_name().as_str()), (made, "Song 0", "Friday"));
    f.screen.frame();
    f.screen.save("setlist");
    assert_eq!(f.screen.frame(), None, "at rest");
    for t in &all_themes() {
        theme::apply(&f.screen.ui, t);
        assert!(f.screen.frame().is_some(), "{}: drawn", t.id);
        shot(&f.screen, &format!("setlist-{}", t.id));
    }
    theme::apply(&f.screen.ui, &theme::chosen(&theme::Places::default(), "", ""));
    f.screen.frame();
    // The panel: a baseline, then E6 (pane 1) twice: the cursor shown on the first slot, then on.
    let nav = |m0: i64, m1: i64, m: i64, c1: i64, cancel: i64| json!({"move:0": m0, "move:1": m1, "move": m, "confirm:1": c1, "cancel": cancel});
    f.navigation(nav(0, 0, 0, 0, 0));
    f.navigation(nav(0, 1, 0, 0, 0));
    f.screen.frame();
    f.navigation(nav(0, 2, 0, 0, 0));
    let cursor = |f: &Fixture| rows(f).iter().position(|r| r.cursor);
    assert_eq!(cursor(&f), Some(1));
    let repainted = f.screen.frame().unwrap();
    assert!(repainted.3 <= 2 * 56 + 4 + 2, "a move repaints the two rows: {repainted:?}");
    // The dial, on the pane last touched: past the view, the view scrolls by the least that shows the cursor's slot whole (the
    // second slot of the list is the first the view has left, so the cursor sits on the row after the last whole one).
    let pv = per_view as i64;
    f.navigation(nav(0, 2, pv, 0, 0));
    assert_eq!((cursor(&f), rows(&f)[0].number as usize), (Some(per_view), 2), "the view moved one row, the cursor on slot {}", per_view + 2);
    assert!(f.screen.ui.get_screen() == 1 && rows(&f).iter().all(|r| !r.playing), "nothing opened by moving");
    // Confirm on pane 1: that slot opens.
    f.navigation(nav(0, 2, pv, 1, 0));
    let first = f.engine.request();
    assert_eq!((first["method"].as_str(), first["params"]["id"].as_str()), (Some("library.load"), Some(&*format!("p{}", per_view + 1))));
    // While it opens: two more chosen by tap; only the last opens next.
    f.screen.ui.global::<SetlistState>().invoke_tapped_slot(3);
    f.screen.ui.global::<SetlistState>().invoke_tapped_slot(4);
    f.reply(&first, json!({"result": {}}));
    let next = f.engine.request();
    assert_eq!(next["params"]["id"].as_str(), Some("p5"), "the last one chosen: the view starts at the second slot, its fifth row"); // a tap names a row of the view
    // Busy (another client's long request): tried again, and it opens.
    f.reply(&next, json!({"error": {"code": -32009, "message": "busy"}}));
    std::thread::sleep(crate::client::BUSY_RETRY + std::time::Duration::from_millis(50)); // asked again after the pause, by the shell's timer
    slint::platform::update_timers_and_animations();
    let again = f.engine.request();
    assert_eq!(again["params"]["id"], next["params"]["id"]);
    f.reply(&again, json!({"result": {}}));
    let prepare = f.engine.request();
    assert_eq!((prepare["method"].as_str(), &prepare["params"]), (Some("performance.prepare"), &json!({"directories": ["/lib/p6"]})), "the next one prepared");
    assert!(rows(&f)[4].playing);
    // E1 (pane 0): the setlist bar's cursor, on the setlists' dropdown, which names the one open; the slots' is gone (one cursor).
    f.navigation(nav(2, 2, pv, 1, 0));
    let stops = f.screen.ui.global::<SetlistState>().get_bar().iter().collect::<Vec<_>>();
    assert_eq!((stops[0].cursor, stops[0].drop, stops[0].text.as_str()), (true, true, "Friday"), "shown on the bar's first stop by the first move");
    assert_eq!(cursor(&f), None, "one cursor");
    // Cancel is Back in one step, with the cursors where they are: Home.
    f.navigation(nav(2, 2, pv, 1, 1));
    assert_eq!(f.screen.ui.get_screen(), 0);
}

// A performance instrument: with the Setlist open and nothing happening, it asks nothing and draws
// nothing (docs/rust-ui.md, idle); a status that says what the last said costs neither.
#[test]
fn setlist_at_rest_costs_no_request_and_no_frame() {
    let performances: Vec<_> = (0..40).map(|i| json!({"id": format!("p{i}"), "name": format!("Song {i}"), "color": "", "path": format!("/lib/p{i}")})).collect();
    let slots: Vec<_> = (0..30).map(|i| json!({"id": format!("p{i}"), "name": format!("Song {i}"), "color": "", "label": ""})).collect();
    let content = json!({
        "setlists": [{"id": "s1", "name": "Friday"}, {"id": "s2", "name": "Saturday"}],
        "performances": performances,
        "setlist": {"format": "oscairn.setlist", "version": 2, "info": {"id": "s1", "name": "Friday"}, "display": {"mode": "list"},
            "pages": [{"name": "Set 1", "slots": slots}]},
    });
    let mut f = Fixture::new("setlist-idle");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(2); // Setlist
    f.serve(13, &content);
    assert_eq!(f.screen.ui.get_screen(), 1, "the Setlist opened");
    let status = json!({"cpuLoad": 0.42, "audioDevice": "null", "sampleRate": 48000});
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": status}))); // the first: the takes and the meters follow
    f.pump();
    // Everything the shell and the screen ask until they are quiet, as a real engine would.
    let mut quiet = 0;
    while quiet < 3 {
        slint::platform::update_timers_and_animations();
        let Some(request) = f.engine.try_request(std::time::Duration::from_millis(60)) else {
            quiet += 1;
            continue;
        };
        quiet = 0;
        let result = match request["method"].as_str().unwrap() {
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "graph.get" => json!({"scene": 1, "scenes": [{"id": 1, "name": "Verse"}]}),
            "library.query" => json!({"items": [], "total": 0}),
            "record.get" => json!({"takes": []}),
            "memory.state" => json!({"systemAvailable": 496u64 << 20, "device": 0}),
            "transport.get" => json!({"tempo": 120.0, "playing": false}),
            "edit.history" => json!({"undo": "", "redo": ""}),
            _ => json!({}),
        };
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})));
        f.pump();
    }
    f.screen.frame();
    f.screen.frame();
    assert_eq!(f.screen.frame(), None, "nothing is drawn at rest");
    // The engine's status that says what the last said: no request, no frame.
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "status", "params": status})));
    f.pump();
    assert!(f.engine.try_request(std::time::Duration::from_millis(700)).is_none(), "an unchanged status asked for something");
    std::thread::sleep(std::time::Duration::from_millis(1200));
    slint::platform::update_timers_and_animations();
    assert!(f.engine.try_request(std::time::Duration::from_millis(500)).is_none(), "nothing is asked at rest");
    assert_eq!(f.screen.frame(), None, "nothing is drawn at rest");
}

// Play from the Setlist without touch: a walk with panel moves only from Home onto the Setlist,
// then the bar's cursor (the third pane, `move:2`) onto the screen's own Play action, Confirm
// opens Play; nothing switches until the press.
#[test]
fn setlist_play_reached_by_the_bar_cursor() {
    let mut f = Fixture::new("setlist-play");
    f.engine.answer(); // session.hello
    f.pump();
    f.reopened();
    let s = &mut f.screen;
    shell::act(Action::Move { pane: Some(0), by: 1 }); // the first move shows the cursor on the first tile
    shell::act(Action::Move { pane: Some(0), by: 2 }); // Setlist
    assert_eq!(s.ui.get_screen(), 0, "nothing opened until confirmed");
    shell::act(Action::Confirm(None));
    assert_eq!(s.ui.get_screen(), 1, "the Setlist");
    shell::act(Action::Move { pane: Some(2), by: 1 }); // the bar's first stop, Back
    shell::act(Action::Move { pane: Some(2), by: 5 }); // past Home, the open apps and the shortcuts to the Setlist's Play
    assert_eq!(s.ui.get_screen(), 1, "moving in the bar switches nothing");
    shell::act(Action::Confirm(None));
    assert_eq!(s.ui.get_screen(), 3, "Play");
}

// The whole Setlist walked with panel moves only: every stop of the setlist bar (the count the
// screen's own bar model declares), every setlist and every bank of the two dropdowns (the counts
// the open list's own model declares) and every slot of the shown view (the count its slots model
// declares, not hard-coded), plus the previous and next song and Play, each pressed and held to a
// real effect on the fake engine or the shown screen — a setlist of the dropdown opens
// (`setlists.get` for that id, the name on the dropdown), a bank of the dropdown and the bar's
// Previous and Next show another bank and ask nothing, a slot opens (`library.load` for that id,
// the row shows playing), the page keys step to another slot, and Play opens Play. Nothing
// switches before the press.
#[test]
fn setlist_walked_with_panel_moves_only() {
    let setlists = json!([{"id": "s1", "name": "Friday"}, {"id": "s2", "name": "Saturday"}]);
    let doc = |id: &str, name: &str, slots: Vec<serde_json::Value>| json!({
        "format": "oscairn.setlist", "version": 2, "info": {"id": id, "name": name}, "display": {"mode": "list"},
        "pages": [{"name": "Set 1", "slots": serde_json::Value::Array(slots)},
                  {"name": "Encore", "slots": [{"id": format!("{id}-e0"), "name": "Last 0", "color": "", "label": ""}, {"id": format!("{id}-e1"), "name": "Last 1", "color": "", "label": ""}]}]});
    let friday_slots: Vec<serde_json::Value> = (0..4).map(|i| json!({"id": format!("a{i}"), "name": format!("Song {i}"), "color": "", "label": ""})).collect();
    let saturday_slots: Vec<serde_json::Value> = (0..4).map(|i| json!({"id": format!("b{i}"), "name": format!("Late {i}"), "color": "", "label": ""})).collect();
    let mut f = Fixture::new("setlist-walk");
    f.engine.answer(); // session.hello
    f.pump();
    let ask = |f: &mut Fixture, what: &str| f.engine.try_request(std::time::Duration::from_secs(30)).unwrap_or_else(|| panic!("the shell sent no request: {what}"));
    let settle = |f: &mut Fixture, setlist_id: &str, slots: &[serde_json::Value]| {
        let mut quiet = 0;
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(12)) {
            quiet += 1;
            assert!(quiet < 500, "settle never came quiet");
            let method = r["method"].as_str().unwrap_or_default().to_string();
            let result = match method.as_str() {
                "library.query" if r["params"]["type"] == "oscairn.setlist" => json!({"items": setlists.clone(), "total": 2}),
                // The setlist's Performances: everything short of whole, so every slot opens (opens() checks the id in it).
                "library.query" if r["params"]["limit"].as_u64() == Some(1000) => json!({"items": [], "total": 1}),
                "library.query" => json!({"items": [], "total": 0}),
                "setlists.get" => doc(setlist_id, if setlist_id == "s2" { "Saturday" } else { "Friday" }, slots.to_vec()),
                "library.load" | "performance.prepare" => json!({}),
                "controllers.view" | "packages.installed" => json!({"accepted": true}),
                _ => json!({}),
            };
            f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": r["id"], "result": result})));
            f.pump();
        }
    };
    // Home → the Setlist, by panel moves only.
    shell::act(Action::Move { pane: Some(0), by: 1 }); // the first move shows the cursor
    shell::act(Action::Move { pane: Some(0), by: 2 }); // the Setlist tile
    assert_eq!(f.screen.ui.get_screen(), 0, "nothing opened until confirmed");
    shell::act(Action::Confirm(None));
    assert_eq!(f.screen.ui.get_screen(), 1, "the Setlist");
    settle(&mut f, "s1", &friday_slots);
    // The setlist bar's stops, counted from the screen's own bar model: the cursor on each, each pressed.
    let stops = |f: &Fixture| f.screen.ui.global::<SetlistState>().get_bar().iter().collect::<Vec<_>>();
    fn menu(f: &Fixture) -> crate::MenuState<'_> {
        f.screen.ui.global::<crate::MenuState>()
    }
    fn chooser(f: &Fixture) -> crate::SetlistPanelState<'_> {
        f.screen.ui.global::<crate::SetlistPanelState>()
    }
    let bank_shown = |f: &Fixture| setlist_bar::shown(f).0;
    let silent = |f: &mut Fixture, what: &str| assert!(f.engine.try_request(std::time::Duration::from_millis(60)).is_none(), "{what} asked the engine for something");
    let n_stops = stops(&f).len();
    assert!(n_stops >= 4, "the screen declares its bar: {n_stops}");
    let mut pressed = 0;
    shell::act(Action::Move { pane: Some(0), by: 1 }); // the first move shows the cursor on the bar's first stop
    for i in 0..n_stops {
        let stop = stops(&f)[i].clone();
        assert!(stop.cursor && stops(&f).iter().filter(|s| s.cursor).count() == 1, "the cursor is on stop {i} alone");
        if stop.drop && i == 0 {
            // The setlist chooser: every setlist of its list (the list's own count) pressed opens that setlist, the
            // last first (so the switch is real), the first last. Nothing is read until the press; Cancel closes it unchanged.
            shell::act(Action::Confirm(None));
            f.screen.frame(); // the list is drawn
            let n_sets = chooser(&f).get_total();
            assert!(chooser(&f).get_open() && n_sets >= 2, "the chooser lists the setlists: {n_sets}");
            shell::act(Action::Move { pane: None, by: 1 });
            shell::act(Action::Cancel(None));
            assert!(!chooser(&f).get_open() && f.screen.ui.get_screen() == 1, "Cancel closes the chooser and stays");
            silent(&mut f, "a chooser opened, walked and closed");
            for set in (0..n_sets).rev() {
                shell::act(Action::Confirm(None));
                shell::act(Action::End(-1)); // the list opens on the one open: from its first row
                shell::act(Action::Move { pane: None, by: set });
                silent(&mut f, "moving in the chooser");
                shell::act(Action::Confirm(None));
                let (id, name, slots) = if set == 0 { ("s1", "Friday", &friday_slots) } else { ("s2", "Saturday", &saturday_slots) };
                let get = ask(&mut f, "open a setlist: confirm on a row of the chooser");
                assert_eq!((get["method"].as_str(), get["params"]["id"].as_str()), (Some("setlists.get"), Some(id)));
                f.reply(&get, json!({"result": {"setlist": doc(id, name, slots.clone())}}));
                settle(&mut f, id, slots);
                assert_eq!((f.screen.ui.global::<SetlistState>().get_name().as_str(), stops(&f)[0].text.as_str(), chooser(&f).get_open()), (name, name, false), "row {set} of the chooser opened {name}");
            }
        } else if stop.drop {
            // The banks' dropdown: every bank of its list pressed shows that bank, the last first; nothing is asked.
            shell::act(Action::Confirm(None));
            f.screen.frame();
            let n_banks = menu(&f).get_rows().row_count();
            assert!(menu(&f).get_open() && n_banks >= 2, "the dropdown lists the banks: {n_banks}");
            shell::act(Action::Cancel(None));
            for bank in (0..n_banks).rev() {
                shell::act(Action::Confirm(None));
                shell::act(Action::End(-1));
                shell::act(Action::Move { pane: None, by: bank as i32 });
                shell::act(Action::Confirm(None));
                assert_eq!((bank_shown(&f), menu(&f).get_open()), (bank as i32 + 1, false), "row {bank} of the dropdown shows that bank");
                assert!(stops(&f)[i].text.ends_with(&format!("{}/{n_banks}", bank + 1)), "the dropdown says the bank: {}", stops(&f)[i].text);
            }
            silent(&mut f, "choosing a bank");
        } else {
            // Previous and Next: the bank before or after, when there is one. From the first bank Previous is off and
            // does nothing; Next shows the second, where Next is off and Previous comes back.
            let next = stop.text == "Next";
            assert_eq!((stop.enabled, bank_shown(&f)), (next, 1), "{}: on the first bank", stop.text);
            shell::act(Action::Confirm(None));
            assert_eq!(bank_shown(&f) > 1, next, "{} pressed on the first bank", stop.text);
            if next {
                assert!(!stops(&f)[i].enabled, "Next is off on the last bank");
                shell::act(Action::Move { pane: Some(0), by: -1 });
                shell::act(Action::Confirm(None)); // Previous, now on: back to the first bank
                assert_eq!(bank_shown(&f), 1, "Previous comes back");
                shell::act(Action::Move { pane: Some(0), by: 1 });
            }
            silent(&mut f, "a bank turned");
        }
        pressed += 1;
        shell::act(Action::Move { pane: Some(0), by: 1 });
    }
    assert_eq!(pressed, n_stops, "every stop of the bar was pressed");
    // The slots: the count the screen's own slots model declares for the view, not hard-coded.
    shell::act(Action::Move { pane: Some(1), by: 1 }); // the cursor onto the first slot
    assert_eq!(f.screen.ui.get_screen(), 1, "moving to the slots switches nothing");
    assert!(stops(&f).iter().all(|s| !s.cursor), "one cursor: the bar's is gone");
    let shown = f.screen.ui.global::<SetlistState>().get_slots().row_count();
    assert!(shown > 0, "the screen declares slots to walk");
    // The previous and next song (the page keys), from the first slot: each opens the slot it steps to.
    shell::act(Action::Confirm(None));
    let first = ask(&mut f, "the first slot (Confirm on the cursor's slot)");
    assert_eq!(first["method"], "library.load");
    f.reply(&first, json!({"result": {}}));
    settle(&mut f, "s1", &friday_slots);
    shell::act(Action::Page(1)); // Next
    let next = ask(&mut f, "next slot (Page 1)");
    assert_eq!(next["method"], "library.load");
    assert_ne!(next["params"]["id"], first["params"]["id"], "Next steps to another slot");
    f.reply(&next, json!({"result": {}}));
    settle(&mut f, "s1", &friday_slots);
    shell::act(Action::Page(-1)); // Previous
    let prev = ask(&mut f, "prev slot (Page -1)");
    assert_eq!(prev["method"], "library.load");
    assert_eq!(prev["params"]["id"], first["params"]["id"], "Previous comes back");
    f.reply(&prev, json!({"result": {}}));
    settle(&mut f, "s1", &friday_slots);
    // Every slot of the view, each pressed and held to what it does: it opens, the row shows playing.
    let mut opened = 0;
    for i in 0..shown {
        shell::act(Action::Confirm(None));
        let load = ask(&mut f, "slot loop: Confirm");
        assert_eq!(load["method"], "library.load", "slot {i} opens");
        assert_eq!(load["params"]["id"], friday_slots[i]["id"], "slot {i} is the one under the cursor");
        f.reply(&load, json!({"result": {}}));
        settle(&mut f, "s1", &friday_slots);
        let at = f.screen.ui.global::<SetlistState>().get_slots().iter().position(|r| r.cursor).unwrap();
        assert!(f.screen.ui.global::<SetlistState>().get_slots().row_data(at).unwrap().playing, "slot {i} is the one playing");
        opened += 1;
        shell::act(Action::Move { pane: Some(1), by: 1 });
    }
    assert_eq!(opened, shown, "every slot of the view was opened");
    // Play, the screen's own action: the bar's cursor, Confirmed, shows Play.
    shell::act(Action::Move { pane: Some(2), by: 1 }); // the bar's first stop, Back
    shell::act(Action::Move { pane: Some(2), by: 5 }); // past Home, the open apps and the shortcuts to the Setlist's Play
    assert_eq!(f.screen.ui.get_screen(), 1, "moving over Play switches nothing");
    shell::act(Action::Confirm(None));
    assert_eq!(f.screen.ui.get_screen(), 3, "Play");
}

/// The real engine (OSCAIRN_ENGINE, which ctest gives when the build has one) with no audio
/// device, in folders of its own (never the user's), ended when dropped. None without one.
struct RealEngine {
    process: std::process::Child,
    home: std::path::PathBuf,
    socket: std::path::PathBuf,
}

impl RealEngine {
    fn start(name: &str, options: &[&str]) -> Option<RealEngine> {
        let engine = std::env::var_os("OSCAIRN_ENGINE").filter(|e| !e.is_empty())?;
        let home = std::env::temp_dir().join(format!("oscairn-ui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // The engine's rule for its socket's folder: private to the user.
        #[cfg(unix)]
        {
            std::fs::create_dir_all(home.join("run")).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(home.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        #[cfg(windows)]
        crate::desktop::windows::make_private_dir(&home.join("run")).unwrap();
        let socket = home.join("run").join("engine.sock");
        let log = std::fs::File::create(home.join("engine.log")).unwrap();
        let process = std::process::Command::new(engine)
            .args(["--socket", socket.to_str().unwrap(), "--audio", "null", "--buffer-frames", "128"])
            .args(options)
            .envs(Self::folders(&home))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        Some(RealEngine { process, home, socket })
    }

    /// HOME and the data and configuration folders, the temporary folder's, for any process the test starts.
    fn folders(home: &std::path::Path) -> [(&'static str, std::path::PathBuf); 3] {
        [("HOME", home.to_path_buf()), ("OSCAIRN_DATA_HOME", home.join("data")), ("OSCAIRN_CONFIG_HOME", home.join("config"))]
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.home.join("engine.log")).unwrap_or_default()
    }

    /// One request on a connection of its own, waiting up to 30 s for the engine to listen; its result.
    fn call(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        self.try_call(method, params).unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    /// As `call`, its error given back rather than failing the test.
    fn try_call(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, serde_json::Value> {
        use std::io::{BufRead, Write};
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let stream = loop {
            match UnixStream::connect(&self.socket) {
                Ok(s) => break s,
                Err(e) if std::time::Instant::now() > deadline => panic!("{method}: {e}; the engine's log:\n{}", self.log()),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        };
        stream.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
        writeln!(&stream, "{}", json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).unwrap();
        for line in std::io::BufReader::new(&stream).lines() {
            let line = line.unwrap_or_else(|e| panic!("{method}: {e}; the engine's log:\n{}", self.log()));
            let doc: serde_json::Value = serde_json::from_str(&line).unwrap();
            if doc["id"] == 1 {
                return doc.get("error").map_or_else(|| Ok(doc["result"].clone()), |e| Err(e.clone()));
            }
        }
        panic!("{method}: no answer; the engine's log:\n{}", self.log())
    }
}

impl Drop for RealEngine {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// Hands the shell its events until `done` or 30 s.
fn run_shell_until(events: &mpsc::Receiver<Event<Request>>, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !done() && std::time::Instant::now() < deadline {
        if let Ok(e) = events.recv_timeout(std::time::Duration::from_millis(200)) {
            shell::dispatch(e);
        }
    }
}

// The shell against the real engine: it answers what the shell asks, the top bar and Home fill in
// from it, and the engine's status reaches the meters. Skipped without one.
#[test]
fn against_the_real_engine() {
    let Some(engine) = RealEngine::start("engine", &[]) else {
        eprintln!("against_the_real_engine: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    let screen = Screen::new();
    let (tx, events) = mpsc::channel();
    shell::start(0, &screen.ui, engine.socket.clone(), &crate::profile::Profile::load(Some("fantom-07")).unwrap(), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    let bar = || screen.ui.global::<Bar>();
    run_shell_until(&events, || bar().get_cpu_known() && !bar().get_tempo().is_empty() && !bar().get_performance().is_empty());
    let shown = (bar().get_cpu_known(), bar().get_tempo().to_string(), bar().get_performance().to_string(), screen.ui.get_engine().to_string());
    let lines: Vec<String> = screen.ui.global::<HomeState>().get_tiles().iter().map(|t| t.line.to_string()).collect();
    assert!(shown.0 && !shown.1.is_empty() && !shown.2.is_empty() && shown.3.is_empty(), "shown {shown:?}; the engine's log:\n{}", engine.log());
    assert!(lines.iter().any(|l| l == "No audio device (--audio null)"), "{lines:?}");
}

/// What the engine reports of the session's setup: the budget, memory classes, capture,
/// repositories and audio, the UI's own memory (`shell`) taken out of what it is part of.
fn session_setup(engine: &RealEngine) -> serde_json::Value {
    let mut memory = engine.call("memory.state", json!({}));
    let shell = memory["shell"].as_u64().unwrap();
    let budget = engine.call("budget.estimate", json!({}))["budget"].clone();
    let status = engine.call("session.status", json!({}));
    for (key, to) in [("reserved", -1i64), ("share", 1)] {
        memory[key] = json!(memory[key].as_i64().unwrap() + to * shell as i64);
    }
    for key in ["systemAvailable", "shell", "committed", "opportunistic"] {
        memory.as_object_mut().unwrap().remove(key); // the machine's and the moment's, not the setup's
    }
    json!({
        "budget": {"cpu": budget["cpu"], "memory": budget["memory"].as_u64().map(|m| m + shell)},
        "memory": memory,
        "capture": engine.call("record.get", json!({}))["retro"]["seconds"],
        "repositories": engine.call("packages.repositories", json!({}))["repositories"],
        "audio": [&status["audioDevice"], &status["sampleRate"], &status["bufferSize"], &status["refusedLoads"]],
    })
}

// The session's setup after a start (docs/rust-ui.md, "Session setup"): the engine started with the
// profile, as the start script's engine-args gives it (--device-profile), then the shell's own start
// against it. The budget, memory classes, capture and repositories are the FANTOM-07's, measured on
// a unit. Needs OSCAIRN_ENGINE.
#[test]
fn session_setup_is_the_fantom_07s() {
    let Some(rust) = RealEngine::start("setup-rust", &["--device-profile", "fantom-07"]) else {
        eprintln!("session_setup_is_the_fantom_07s: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    let screen = Screen::new();
    let (tx, events) = mpsc::channel();
    shell::start(0, &screen.ui, rust.socket.clone(), &crate::profile::Profile::load(Some("fantom-07")).unwrap(), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    // A shell's size, not this test binary's (every test's windows are in it: more than the device allows its UI).
    shell::memory_override(Some(64 << 20));
    let bar = || screen.ui.global::<Bar>();
    run_shell_until(&events, || !bar().get_performance().is_empty()); // connected, memory.shell and the reopen answered before
    let shell = rust.call("memory.state", json!({}))["shell"].as_u64().unwrap();
    assert!(shell > 1 << 20, "the shell sends its own memory: {shell}");

    let r = session_setup(&rust);
    const MIB: u64 = 1 << 20;
    let m = &r["memory"];
    let always = json!([{"app": "oscairn.performance", "reserve": 0}, {"app": "oscairn.library", "reserve": 0}]); // in the shell's own memory
    assert_eq!(
        (&r["budget"]["cpu"], &m["device"], &m["floor"], &m["margin"], &m["available"], &m["alwaysAvailable"], &r["capture"]),
        (&json!(0.75), &json!(992 * MIB), &json!(300 * MIB), &json!(992 * MIB / 20), &json!(100 * MIB), &always, &json!(30)),
        "the FANTOM-07's, as measured on a unit"
    );
}

fn play_graph() -> serde_json::Value {
    json!({
        "nodes": [
            {"id": 1, "name": "Rhodes", "audioInputs": [], "audioOutputs": [{"channels": 2}], "noteInputs": 1, "noteOutputs": 0},
            {"id": 3, "name": "Hall", "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}], "noteInputs": 0, "noteOutputs": 0},
            {"id": 4, "name": "Bass", "audioInputs": [], "audioOutputs": [{"channels": 1}], "noteInputs": 1, "noteOutputs": 0},
        ],
        "parts": [
            {"id": 10, "name": "Keys", "level": 0.5, "mute": false, "solo": false, "chain": [1],
             "input": {"kind": "notes", "devices": [], "zones": [{"keys": [36, 96], "transpose": 0}]}},
            {"id": 11, "name": "Bass", "level": 1.0, "mute": false, "solo": false, "chain": [4],
             "input": {"kind": "notes", "devices": [], "zones": [{"keys": [0, 59], "transpose": 0}]}},
            {"id": 12, "name": "Reverb", "level": 0.8, "mute": false, "solo": false, "chain": [3], "input": {"kind": "bus"}},
        ],
        "wires": [],
        "scenes": [{"id": 1, "name": "Verse"}, {"id": 2, "name": "Chorus"}], "scene": 2,
        "master": {"level": 1.0, "pan": 0.0},
    })
}

/// A viewable copy of the picture in target/screens/NAME.png: a PNG made by hand (stored zlib
/// blocks, no image crate).
fn png(s: &Screen, name: &str) {
    png_in("target/screens", s, name);
}

/// The same for a screen in a theme: target/theme-shots/NAME.png, which the theme work looks at.
fn shot(s: &Screen, name: &str) {
    png_in("target/theme-shots", s, name);
}

fn png_in(folder: &str, s: &Screen, name: &str) {
    png_of(folder, &s.pixels, s.w, s.h, name);
}

/// A part of the picture, each of its pixels `zoom` across, in target/theme-shots/NAME.png: for looking closely.
fn png_crop(s: &Screen, name: &str, r: Rect, zoom: usize) {
    let (x0, y0, w, h) = (r.0 as usize, r.1 as usize, r.2 as usize, r.3 as usize);
    let mut out = Vec::with_capacity(w * h * zoom * zoom);
    for y in 0..h * zoom {
        for x in 0..w * zoom {
            out.push(s.pixels[(y0 + y / zoom) * s.w + x0 + x / zoom]);
        }
    }
    png_of("target/theme-shots", &out, w * zoom, h * zoom, name);
}

fn png_of(folder: &str, pixels: &[Rgb8Pixel], w: usize, h: usize, name: &str) {
    use std::io::Write;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    let mut raw = Vec::new();
    for y in 0..h {
        raw.push(0u8);
        raw.extend(pixels[y * w..(y + 1) * w].iter().flat_map(|p| [p.r, p.g, p.b]));
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(c) = chunks.next() {
        z.push(u8::from(chunks.peek().is_none()));
        z.extend((c.len() as u16).to_le_bytes());
        z.extend((!(c.len() as u16)).to_le_bytes());
        z.extend(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    let crc = |data: &[u8]| {
        let mut crc = !0u32;
        for &x in data {
            crc ^= x as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    };
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    };
    let mut head = Vec::new();
    head.extend((w as u32).to_be_bytes());
    head.extend((h as u32).to_be_bytes());
    head.extend([8, 2, 0, 0, 0]);
    chunk(b"IHDR", &head);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    std::fs::File::create(dir.join(format!("{name}.png"))).unwrap().write_all(&out).unwrap();
}

/// The next request that is not a meter poll (the timer may fire between a test's steps), polls answered.
fn next_edit(f: &mut Fixture) -> serde_json::Value {
    loop {
        let r = f.engine.request();
        match r["method"].as_str() {
            Some("parts.meters") => f.reply(&r, json!({"result": {"meters": []}})),
            Some("edit.history") => f.reply(&r, json!({"result": {"undo": "", "redo": ""}})),
            Some("controllers.view") => f.reply(&r, json!({"result": {"accepted": true}})), // what the knob row tells the engine
            Some("assignments.get" | "play.get" | "controllers.sceneSelect") => f.reply(&r, json!({"result": {}})), // what the controls panel and the scene row show
            // The JUCE strip commits after a level, solo or master edit; counted, answered.
            Some("graph.commit") => {
                COMMITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                f.reply(&r, json!({"result": {"revision": 1}}));
            }
            _ => return r,
        }
    }
}

static COMMITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// Play on the shell: the Performance's scenes, parts and master from graph.get; the left knob
// (pane 0) through the scenes and the right (pane 1) through the parts, a press selecting a scene
// or a part (Part, below); touch on the scene tiles, M, S and the faders; levels moved live by
// controls.changed; the meters asked only while Play is shown; Cancel drops the cursors, then goes
// back; Edit opens the Parts list.
#[test]
fn play_by_panes_touch_and_meters() {
    let mut f = Fixture::new("play");
    f.engine.answer(); // session.hello
    f.pump();
    f.screen.ui.global::<HomeState>().invoke_tapped(0); // Performance: Play
    assert_eq!(f.screen.ui.get_screen(), 3);
    // The shell's eleven on connecting, then Play's controls.changed subscription, made afresh (unsubscribe, subscribe):
    // the control popup (issue #513) had it subscribed on Home.
    let mut methods = vec![];
    for _ in 0..14 {
        let request = f.engine.request();
        let method = request["method"].as_str().unwrap().to_string();
        let result = match method.as_str() {
            "performance.info" => json!({"id": "p1", "name": "Grand", "unsaved": false}),
            "graph.get" => play_graph(),
            "library.query" => json!({"items": [], "total": 0}),
            _ => json!({}),
        };
        methods.push(method);
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": result})));
        f.pump();
    }
    assert_eq!(methods.iter().filter(|m| *m == "graph.get").count(), 1, "graph.get asked once, not again by Play: {methods:?}");
    assert_eq!(methods.iter().filter(|m| *m == "subscribe").count(), 2, "{methods:?}");
    let ui = f.screen.ui.clone_strong();
    let play = ui.global::<crate::PlayState>();
    let strips = |f: &Fixture| f.screen.ui.global::<crate::PlayState>().get_strips().iter().collect::<Vec<_>>();
    let scenes = |f: &Fixture| f.screen.ui.global::<crate::PlayState>().get_scenes().iter().collect::<Vec<_>>();
    assert_eq!(title(&f.screen.ui), "Grand  ·  Chorus");
    let names: Vec<_> = strips(&f).iter().map(|s| (s.name.to_string(), s.detail.to_string())).collect();
    assert_eq!(names, [("Keys".into(), "Rhodes · Any device · C2–C7".into()), ("Bass".into(), "Bass · Any device · C-1–B3".into()), ("Reverb".into(), "Bus · Hall".into())]);
    assert!(play.get_has_master() && (play.get_master().fraction - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3, "the master's level 1 of 0..2");
    assert!((strips(&f)[0].fraction - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
    let scene_state: Vec<_> = scenes(&f).iter().map(|s| (s.filled, s.on)).collect();
    assert_eq!(scene_state, [(true, false), (true, true), (false, false), (false, false), (false, false), (false, false), (false, false), (false, false)]);
    assert!(!play.get_can_step(), "not the setlist's Performance");
    f.screen.frame();
    f.screen.save("play");
    png(&f.screen, "play");
    assert_eq!(f.screen.frame(), None, "at rest");
    // The panel: a baseline, then E1 (pane 0) once: the cursor on the first scene; press: it plays.
    let mut total = std::collections::BTreeMap::<&str, i64>::new();
    let mut nav = |f: &mut Fixture, key: &'static str, by: i64| {
        *total.entry(key).or_default() += by;
        f.navigation(json!(total.clone()));
    };
    nav(&mut f, "move:0", 0);
    nav(&mut f, "move:0", 1);
    assert_eq!(scenes(&f).iter().position(|s| s.cursor), Some(0));
    let repainted = f.screen.frame().unwrap();
    assert!(repainted.1 >= 48 && repainted.1 + repainted.3 <= 48 + 6 + 44 + 2, "a scene cursor repaints the scene row only: {repainted:?}");
    nav(&mut f, "confirm:0", 1);
    let select = next_edit(&mut f);
    assert_eq!((select["method"].as_str(), select["params"]["scene"].as_u64()), (Some("scenes.select"), Some(1)));
    assert_eq!(scenes(&f).iter().position(|s| s.on), Some(0), "shown at once");
    f.reply(&select, json!({"result": {"accepted": true}}));
    // Accepted, the graph is read again: scenes.select commits nothing, so the real engine sends no
    // graph.changed, and the top bar's scene would stay the one before.
    let mut selected = play_graph();
    selected["scene"] = json!(1);
    for (method, result) in [("performance.info", json!({"id": "p1", "name": "Grand", "unsaved": false})), ("graph.get", selected)] {
        let r = next_edit(&mut f);
        assert_eq!(r["method"].as_str(), Some(method));
        f.reply(&r, json!({ "result": result }));
    }
    assert_eq!(f.screen.ui.global::<Bar>().get_scene().as_str(), "Verse");
    // E6 (pane 1) twice: the cursor on the first part, then the second; M on it mutes.
    nav(&mut f, "move:1", 1);
    nav(&mut f, "move:1", 1);
    assert_eq!(strips(&f).iter().position(|s| s.cursor), Some(1));
    play.invoke_mute_tapped(1); // a press here selects the part (Part screen, below); M mutes
    let mute = next_edit(&mut f);
    assert_eq!((mute["method"].as_str(), mute["params"].clone()), (Some("parts.level"), json!({"part": 11, "level": 1.0, "mute": true})));
    f.reply(&mute, json!({"result": {"accepted": true}}));
    assert!(strips(&f)[1].mute && strips(&f)[1].dim);
    // Touch: M on the first part, S on the second, a fader to its middle (a quarter of the level).
    play.invoke_mute_tapped(0);
    let r = next_edit(&mut f);
    assert_eq!((r["method"].as_str(), r["params"]["part"].as_u64(), r["params"]["mute"].as_bool()), (Some("parts.level"), Some(10), Some(true)));
    f.reply(&r, json!({"result": {}}));
    play.invoke_solo_tapped(1);
    let r = next_edit(&mut f);
    assert_eq!((r["method"].as_str(), r["params"].clone()), (Some("parts.solo"), json!({"part": 11, "solo": true})));
    f.reply(&r, json!({"result": {}}));
    play.invoke_level(2, 0.5);
    let r = next_edit(&mut f);
    assert_eq!((r["method"].as_str(), r["params"]["part"].as_u64(), r["params"]["level"].as_f64()), (Some("parts.level"), Some(12), Some(0.25)));
    f.reply(&r, json!({"result": {}}));
    play.invoke_level(-1, 0.5);
    let r = next_edit(&mut f);
    assert_eq!((r["method"].as_str(), r["params"]["level"].as_f64()), (Some("master.set"), Some(0.5)));
    f.reply(&r, json!({"result": {}}));
    // A level moved live; a finger on a fader keeps the engine's value from it. (The fake engine
    // does not push controls.changed by itself: the notification is sent by hand.)
    let live = |f: &mut Fixture, level: f64| {
        f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controls.changed", "params": {"parts": [{"part": 10, "level": level, "mute": false}], "master": {"level": 0.5, "pan": 0.0}}})));
        f.pump();
    };
    live(&mut f, 0.81);
    assert!((strips(&f)[0].fraction - 0.9).abs() < 1e-6, "the level moved live");
    play.invoke_held(0, true);
    live(&mut f, 0.25);
    assert!((strips(&f)[0].fraction - 0.9).abs() < 1e-6, "held: the engine's value waits");
    play.invoke_held(0, false);
    live(&mut f, 0.25);
    assert!((strips(&f)[0].fraction - 0.5).abs() < 1e-6);
    // The meters: asked on a timer while Play is shown, one at a time; only the strip's own area repaints.
    f.screen.frame();
    std::thread::sleep(std::time::Duration::from_millis(150));
    f.screen.frame();
    let mut history = 0;
    let r = loop {
        let r = f.engine.request();
        if r["method"] == "edit.history" {
            // A level moved live is an undoable edit with no graph.changed: what undo names is asked.
            history += 1;
            f.reply(&r, json!({"result": {"undo": "Keys level", "redo": ""}}));
            continue;
        }
        if matches!(r["method"].as_str(), Some("params.list" | "controllers.view")) {
            // Touching a part strip's fader selects its knobs (#999 Idea 2).
            f.reply(&r, json!({"result": {"parameters": []}}));
            continue;
        }
        if r["method"] != "graph.commit" {
            break r;
        }
        COMMITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        f.reply(&r, json!({"result": {"revision": 1}}));
    };
    assert_eq!(r["method"], "parts.meters");
    assert!(history >= 1, "controls.changed with a part's level asks edit.history");
    f.screen.frame(); // the bar's Undo, named now
    // The scene select sent no commit (the engine does it); each mute, the solo, the level and the master did.
    assert_eq!(COMMITS.load(std::sync::atomic::Ordering::SeqCst), 5);
    f.reply(&r, json!({"result": {"meters": [{"part": 10, "peak": 0.5, "channels": [0.5, 1.0], "stolen": 0, "hardChokes": 0}]}}));
    assert_eq!((strips(&f)[0].channels, strips(&f)[0].peak_a, strips(&f)[0].peak_b), (2, 0.82, 0.91));
    let repainted = f.screen.frame().unwrap();
    assert!(repainted.2 < 200, "a meter repaints its strip, not the screen: {repainted:?}");
    f.screen.save("play-meters");
    png(&f.screen, "play-meters");
    // Cancel is Back in one step, the cursors where they are: Home, no more meters. controls.changed stays subscribed, as
    // the control popup (issue #513) is on by default; with it off the subscription ends (tests/popup.rs).
    nav(&mut f, "cancel", 1);
    assert_eq!(f.screen.ui.get_screen(), 0);
    // Open Play again, and Edit (the top bar's last action): the Parts list, in this UI.
    f.screen.ui.global::<HomeState>().invoke_tapped(0);
    assert_eq!(f.screen.ui.get_screen(), 3);
    f.screen.ui.global::<Bar>().invoke_action(5);
    assert_eq!(f.screen.ui.get_screen(), 9);
}

// Previous and Next on Play, the page keys, only while the Performance is the setlist's.
#[test]
fn play_steps_through_the_setlist_only_when_it_follows_it() {
    let mut s = Screen::new();
    let mut play = crate::play::Screen::new(&s.ui);
    assert_eq!(play.act(Action::Page(1)), crate::play::Outcome::Stay);
    play.follow(true);
    assert!(s.ui.global::<crate::PlayState>().get_can_step());
    assert_eq!(play.act(Action::Page(-1)), crate::play::Outcome::Step(-1));
    play.follow(false);
    assert!(!s.ui.global::<crate::PlayState>().get_can_step());
    assert_eq!(play.act(Action::Cancel(None)), crate::play::Outcome::Back);
    s.frame();
}

// Play draws in the built-in themes and an odd one (large type, extreme colors).
#[test]
fn play_draws_in_every_theme() {
    let mut s = Screen::new();
    let mut play = crate::play::Screen::new(&s.ui);
    play.graph(&play_graph());
    s.ui.set_screen(3);
    play.meters(&json!({"meters": [{"part": 10, "peak": 0.5, "channels": [0.5, 1.0]}, {"part": 11, "peak": 2.0, "channels": [2.0]}]}));
    // A take recording, slow, so every theme draws the top bar's mark and Play's.
    let bar = s.ui.global::<Bar>();
    bar.set_recording(true);
    bar.set_recording_time("12:07".into());
    bar.set_recording_behind(true);
    bar.set_performance("Grand Piano".into());
    bar.set_scene("Chorus".into());
    let loaded = all_themes();
    for t in &loaded {
        theme::apply(&s.ui, t);
        assert!(s.frame().is_some(), "{}: drawn", t.id);
        play.shown(); // the strips a view holds depend on the paddings
        s.frame();
        s.save(&format!("play-{}", t.id));
        png(&s, &format!("play-{}", t.id));
        shot(&s, &format!("play-{}", t.id));
    }
    at_fantom_scale(&mut s, "play", || play.graph(&play_graph()));
}

#[cfg(test)]
#[cfg(unix)]
mod apps_host;
#[cfg(unix)]
mod compositor;
#[cfg(unix)]
mod plugin_screen;
mod home_apps;
#[cfg(unix)]
mod launcher;
mod quick;
mod embedded;
mod play_controls;
mod bar;
mod play;
mod row;
mod scene;
mod scene_aside;
mod part;
mod part_edit;
mod widget_runtime;
mod widget_check;
#[cfg(feature = "widgets")]
mod widget_windows;
mod part_page;
mod part_zones;
mod keyboard;
mod pages;
mod chain;
mod chain_splits;
mod chain_boxes;
mod chain_presets;
mod chain_import;
mod sounds_filters;
mod library_fake;
mod library;
mod library_list;
mod library_open;
mod library_items;
mod library_setlist;
mod setlist_ahead;
mod setlist_bar;
mod setlist_manage;
mod setlist_edit;
mod setlist_recall;
mod library_install;
mod library_manage;
mod library_catalog;
mod library_import;
mod library_missing;
mod library_shots;
mod library_shell;
#[cfg(unix)]
mod logs;
mod settings_diagnostics;
mod settings_fake;
mod settings;
mod settings_backup;
mod settings_plugins;
mod settings_second;
mod settings_shell;
mod settings_shots;
mod settings_update;
mod recorder;
mod panel_keys;
mod piano;
mod shellpages;
mod envelope;
mod palette;
mod fm_cost;
mod grid;
mod tab_placement;
mod jacks;
mod tabs;
mod tabs_model;
mod vertical_tabs;
mod search;
mod shots;
mod loading;
mod overlays;
mod sub_windows;
mod tempo;
// shortcut: POSIX only (its proxy, guard and engine helpers use Unix sockets, modes and process groups); port with the
// Windows real-engine runs (RFC 0041). The RealEngine tests above run on Windows.
#[cfg(unix)]
mod real_engine;
mod views;
mod parts;
mod mixer;
mod wires;
mod routing;
mod controls;
mod panel;
mod layout;
mod plugin_layout;
mod item_picker;
mod drawbars;
mod plugin_pages;
mod editor_reachability;
mod widgets;
mod param_list;
mod fm_layout;
mod light_theme;
mod chrome;
mod owner;
mod scroll;
mod wheel;
mod library_layout;
mod library_bubbles;
mod library_compact;
mod library_info;
mod library_rows;
mod library_tabs;
mod panel_steps;
mod theme_pictures;
mod turned;
mod knobbar;
mod windows;
mod popup;
mod switcher;
mod web_shots;
#[cfg(feature = "widgets")]
mod kitchen_sink;

// `apply` puts every property of a theme in the window's `Theme` global: the nine colors and the
// optional two, the metrics, the eight style choices, the wires, the splash's colors, and what is
// derived (a dark theme, the text on the accent, the piano keys' inks); a second window is its own.
#[test]
fn applying_a_theme_sets_every_property() {
    let s = Screen::new();
    let other = Screen::new();
    for t in &all_themes() {
        theme::apply(&s.ui, t);
        let (g, d) = (s.ui.global::<crate::Theme>(), &t.data);
        let colors = [g.get_background(), g.get_surface(), g.get_raised(), g.get_border(), g.get_text(), g.get_muted(), g.get_accent(), g.get_positive(), g.get_danger()];
        assert_eq!(colors, d.colors, "{}", t.id);
        assert_eq!((g.get_warning(), g.get_focus()), (d.warning.unwrap_or(slint::Color::from_rgb_u8(0xa7, 0x88, 0x15)), d.focus.unwrap_or(d.colors[6])), "{}", t.id);
        assert_eq!((g.get_radius(), g.get_font_scale(), g.get_spacing()), (d.radius, d.font_scale, d.spacing), "{}", t.id);
        assert_eq!((g.get_gap(), g.get_margin(), g.get_pad(), g.get_pad_wide(), g.get_pad_narrow(), g.get_pad_tight()), (4. * d.spacing, 6. * d.spacing, 10. * d.spacing, 12. * d.spacing, 8. * d.spacing, 4. * d.spacing), "{}: paddings and gaps scale", t.id);
        // The scroll bar's width is the theme's `scrollWidth` (the bar fills it, nothing around); a list's gap to it is the tight padding.
        assert_eq!(g.get_scroll_lane(), d.scroll_width, "{}: the scroll bar's width is the theme's", t.id);
        assert_eq!(g.get_scroll_gap(), g.get_pad_tight(), "{}: a list's gap to its scroll bar is the tight padding", t.id);
        let st = d.style;
        assert_eq!((g.get_buttons(), g.get_edges(), g.get_depth(), g.get_sliders()), (st.buttons, st.edges, st.depth, st.sliders), "{}", t.id);
        assert_eq!((g.get_tabs(), g.get_tab_join(), g.get_marks(), g.get_sections(), g.get_rows()), (st.tabs, st.tab_join, st.marks, st.sections, st.rows), "{}", t.id);
        let w = d.wires;
        assert_eq!([g.get_wire_audio(), g.get_wire_notes(), g.get_wire_disabled(), g.get_wire_draining(), g.get_wire_unconnected(), g.get_wire_control()], [w.audio, w.notes, w.disabled, w.draining, w.unconnected, w.control], "{}", t.id);
        assert_eq!((g.get_splash_background(), g.get_splash_ink()), (d.splash.background.unwrap_or(d.colors[0]), d.splash.ink.unwrap_or(d.colors[4])), "{}", t.id);
        assert_eq!(g.get_dark(), t.id != "oscairn-light" && t.id != "odd-joined", "{}: a dark background", t.id);
        let light_accent = t.id == "oscairn-dark" || t.id == "oscairn-classic" || t.id == "oscairn-block" || t.id == "odd";
        assert_eq!(g.get_on_accent(), if light_accent { slint::Color::from_rgb_u8(0, 0, 0) } else { slint::Color::from_rgb_u8(255, 255, 255) }, "{}: black on a bright accent", t.id);
        assert_eq!(theme::section_gap(&s.ui, 6.), if t.data.style.sections == crate::SectionStyle::Joined { 0. } else { 6. * d.spacing }, "{}", t.id);
    }
    // Held per window: the other one still has what it had.
    assert_eq!(other.ui.global::<crate::Theme>().get_radius(), 6., "a theme applied to one window is not another's");
}

// A meter that changes every tick (the device sees the load about once a second) repaints only the
// meter's own rows in the resource section, on the Library screen as on Home: one frame per change,
// no pixel outside the section changes, and the section and the tempo beside it never move (the
// figures are in fixed-width boxes, so a changing value does not lay the bar out again). Setting the
// same figure again draws nothing. C4 of the library idle series (docs/rust-ui.md: a changing meter
// must repaint only itself, and idle means nothing drawn).
#[test]
fn a_meter_update_stays_in_the_meter_area_while_the_values_change() {
    for screen in [0, 13] {
        let mut s = Screen::new();
        settings(&s.ui, Show::Both, Show::Both);
        meters(&s.ui, 1, 30);
        s.ui.set_screen(screen);
        s.ui.global::<Bar>().set_performance("Dusk Choir".into());
        s.ui.global::<Bar>().set_tempo("120.0 BPM".into());
        s.frame();
        assert_eq!(s.frame(), None, "at rest screen {screen}");
        let section = s.resources();
        let mut seen = Vec::new();
        for cpu in [1, 74, 75, 89, 90, 100, 42, 7] {
            // A change of the value and of the level color (crossing 75% and 90%) both stay in the meter rows.
            let before = s.pixels.clone();
            meters(&s.ui, cpu, (cpu * 3) % 100);
            let repainted = s.frame().expect("a change draws");
            assert!(within(repainted, section), "screen {screen} cpu {cpu}: repainted {repainted:?}, the section is {section:?}");
            // The region is the meter's own rows, not the whole section: it starts right of the labels' column
            // (the labels never change), so a re-laid-out bar (a region the width of the section) fails here.
            assert!(repainted.0 > section.0 && repainted.1 > 0 && repainted.3 < section.1 + section.3, "cpu {cpu}: repainted {repainted:?} is the whole section {section:?}");
            assert_eq!(changed_outside(&before, &s.pixels, section), 0, "cpu {cpu}");
            seen.push((s.ui.get_resources_x(), s.ui.get_resources_width(), s.ui.get_tempo_x()));
            meters(&s.ui, cpu, (cpu * 3) % 100);
            assert_eq!(s.frame(), None, "screen {screen} cpu {cpu} set again");
        }
        // A changing figure never moves the section or the tempo (fixed-width columns and digit cells).
        assert!(seen.windows(2).all(|w| w[0] == w[1]), "screen {screen}: the section or tempo moved: {seen:?}");
    }
}

// The device's display (the vendored KMS backend's dumb buffers): two buffers swapped at each
// present and drawn a quarter turn round, as the FANTOM-07's panel is. A buffer comes back two
// frames old, which the software renderer repaints in part; upstream's three came back three
// old and every frame was painted whole (13.5 ms each on the unit, twice a second for the meters).
// The ages are the backend's own (age.rs); what each present shows is compared with whole frames.
#[path = "../vendor/i-slint-backend-linuxkms-1.18.1/display/swdisplay/age.rs"]
mod age;

// A GPU build takes only a GPU's OpenGL (#911): the vendored backend's own check of GL_RENDERER (renderer/femtovg.rs).
#[path = "../vendor/i-slint-backend-linuxkms-1.18.1/renderer/software_gl.rs"]
mod software_gl;

#[test]
fn an_opengl_that_draws_on_the_cpu_is_no_gpu() {
    for cpu in ["llvmpipe (LLVM 20.1.2, 128 bits)", "softpipe", "Software Rasterizer", "zink Vulkan 1.4(llvmpipe (LLVM 20.1.2, 128 bits) (LLVMPIPE))", "virgl (LLVMPIPE (LLVM 20.1.2, 256 bits))"] {
        assert!(software_gl::is_software(cpu), "{cpu}");
    }
    for gpu in ["Mali-G610 MC4 (Panfrost)", "V3D 7.1.7.0", "V3D 7.1.10.2", "Vivante GC7000 rev 6214", "Vivante GC600 rev 4653", "Mesa Intel(R) UHD Graphics 620 (KBL GT2)"] {
        assert!(!software_gl::is_software(gpu), "{gpu}");
    }
}

#[test]
fn the_devices_buffers_repaint_only_the_meters_for_a_meter_change() {
    use slint::platform::software_renderer::RenderingRotation;
    // What each present shows and how many pixels it repainted: by the device's buffers, or whole frames.
    fn run(device: bool) -> Vec<(Vec<Rgb8Pixel>, i32)> {
        let s = Screen::new();
        settings(&s.ui, Show::Both, Show::Both);
        let mut buffers = [vec![Rgb8Pixel::default(); W * H], vec![Rgb8Pixel::default(); W * H]];
        let mut ages = [0u8, 0u8];
        let mut back = 0;
        let mut shown = Vec::new();
        for cpu in [1, 74, 75, 89, 90, 100, 42, 7, 8, 9] {
            meters(&s.ui, cpu, (cpu * 3) % 100);
            slint::platform::update_timers_and_animations();
            let mut painted = 0;
            s.window.draw_if_needed(|renderer| {
                // The backend's choice (renderer/sw.rs).
                renderer.set_repaint_buffer_type(match ages[back] {
                    _ if !device => RepaintBufferType::NewBuffer,
                    1 => RepaintBufferType::ReusedBuffer,
                    2 => RepaintBufferType::SwappedBuffers,
                    _ => RepaintBufferType::NewBuffer,
                });
                renderer.set_rendering_rotation(RenderingRotation::Rotate90);
                let region = renderer.render(&mut buffers[back], H);
                painted = region.iter().map(|(_, size)| (size.width * size.height) as i32).sum();
            });
            assert!(painted > 0, "cpu {cpu} draws");
            shown.push((buffers[back].clone(), painted));
            let (a, b) = ages.split_at_mut(1);
            if back == 0 { age::presented(&mut a[0], &mut b[0]) } else { age::presented(&mut b[0], &mut a[0]) }
            back = 1 - back;
        }
        shown
    }
    let (device, whole) = (run(true), run(false));
    for (i, ((pixels, painted), (expected, all))) in device.iter().zip(&whole).enumerate() {
        assert_eq!(*all, (W * H) as i32, "frame {i}: a new buffer is painted whole");
        assert!(pixels == expected, "frame {i}: the buffer shown is not the whole frame's picture");
        // The first two frames fill the two buffers and the next two find the renderer's memory empty.
        if i >= 4 {
            assert!(*painted < (W * H / 50) as i32, "frame {i}: repainted {painted} pixels of {}", W * H);
        }
    }
}

// The engine is told which app is in front, once per change, so it lets go the one used longest ago first (RFC 0025).
#[test]
fn the_engine_is_told_which_app_is_in_front() {
    use shell::Screen;
    let mut f = Fixture::new("front");
    f.engine.answer(); // session.hello
    f.pump();
    for screen in [Screen::Library, Screen::Settings, Screen::Setlist, Screen::Setlist, Screen::Play, Screen::Params] {
        shell::goto(screen);
        f.drain();
        while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(30)) {
            f.reply(&r, json!({"result": {}}));
        }
    }
    assert_eq!(f.engine.fronts, ["oscairn.library", "oscairn.settings", "oscairn.setlist", "oscairn.performance"]);
}

// The shift pill appears when the engine reports a non-zero octave or transpose shift, and tapping it
// sends controllers.resetShift (#982).
#[test]
fn shift_pill_shown_and_tapped_resets() {
    let mut f = Fixture::new("shift-pill");
    f.engine.answer(); // session.hello
    f.pump();
    let pill = |f: &Fixture| f.screen.ui.global::<Bar>().get_shift_pill().to_string();
    assert_eq!(pill(&f), "", "no pill at start");
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"octaveShift": 12, "transposeShift": 0}})));
    f.pump();
    assert_eq!(pill(&f), "OCT +1");
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"octaveShift": 12, "transposeShift": -2}})));
    f.pump();
    assert_eq!(pill(&f), "OCT +1  TR -2");
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"octaveShift": 0, "transposeShift": 0}})));
    f.pump();
    assert_eq!(pill(&f), "");
    // A non-zero shift, then tap the pill: the shell sends controllers.resetShift.
    f.engine.send(&format!("{}\n", json!({"jsonrpc": "2.0", "method": "controllers", "params": {"octaveShift": -12, "transposeShift": 3}})));
    f.pump();
    assert_eq!(pill(&f), "OCT -1  TR +3");
    f.screen.ui.global::<Bar>().invoke_shift_pill_tapped();
    f.drain();
    let mut found = false;
    while let Some(r) = f.engine.try_request(std::time::Duration::from_millis(200)) {
        f.reply(&r, json!({"result": {"accepted": true}}));
        if r["method"] == "controllers.resetShift" {
            found = true;
            break;
        }
    }
    assert!(found, "the pill tap sent controllers.resetShift");
}
