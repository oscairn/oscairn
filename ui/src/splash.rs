// SPDX-License-Identifier: AGPL-3.0-or-later
//! Theme splash SVGs (#653), drawn once, outside the UI: by this program run as a helper
//! (`oscairn-ui --draw-splash SVG PNG WIDTH HEIGHT`), fitted within the window's size class and saved as a PNG in the
//! host's own folder, outside every theme (`<config>/splash-cache/<id>-<hash of the SVG>/<width>x<height>.png`), so no
//! theme file can stand in for one. The UI only ever shows that PNG, its header checked first, never the SVG.
//!
//! What an SVG costs to draw is not bounded by its file's size, so the helper runs with a time limit, a memory limit
//! (polled by this side on every system, and on Linux its address space limited too), no core file and a CPU-time
//! limit; an abort or a kill ends only the helper (and an abort writes no crash report). It gets no environment and
//! runs in the drawing's folder. It reads nothing but the SVG: a compressed file and pictures from other files are
//! refused, and text is drawn with the UI's own font (Inter), so it looks the same everywhere. A drawing that fails
//! leaves no PNG, and is remembered so it is not tried again at that size; one written half by a helper that was
//! killed is removed. Drawings of an SVG that changed or whose theme is gone are removed when a theme is shown.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The longest a drawing may take.
pub const TIME_LIMIT: Duration = Duration::from_secs(10);
/// The most memory the helper may use while it draws.
pub const MEMORY_LIMIT: u64 = 256 << 20;
/// The largest side of a drawing, in pixels.
pub const MAX_SIDE: u32 = 4096;
/// The largest SVG read (as theme.rs's splash limit).
const MAX_SVG: u64 = 1 << 20;
/// The size drawn at install when no window has been shown yet.
const FALLBACK: (u32, u32) = (1280, 720);
/// Window sizes are drawn for in steps of this many pixels a side (the size class), not one drawing per pixel.
const STEP: u32 = 128;

const INTER_REGULAR: &[u8] = include_bytes!("../../hosts/common/themes/oscairn-dark/fonts/Inter-Regular.ttf");
const INTER_BOLD: &[u8] = include_bytes!("../../hosts/common/themes/oscairn-dark/fonts/Inter-Bold.ttf");

/// The window size last seen, packed (width << 32 | height); 0 before any.
static SCREEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The drawings under way, so one is not started twice.
static DRAWING: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
/// The folders being drawn into, which `prune` leaves alone (an install's source is not in place yet).
static BUSY: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

thread_local! {
    /// The SVG of the theme shown, if its splash is one, and the folder its drawings are kept in.
    static SHOWN: std::cell::RefCell<Option<(PathBuf, PathBuf)>> = const { std::cell::RefCell::new(None) };
}

/// The size to draw at: the last window's size class, within MAX_SIDE.
pub fn screen() -> (u32, u32) {
    match SCREEN.load(std::sync::atomic::Ordering::Relaxed) {
        0 => class(FALLBACK.0, FALLBACK.1),
        s => ((s >> 32) as u32, s as u32),
    }
}

/// A window's size class: each side rounded up to a STEP, within MAX_SIDE. Its drawing fits within it.
pub fn class(w: u32, h: u32) -> (u32, u32) {
    let up = |n: u32| (n.max(1).div_ceil(STEP) * STEP).min(MAX_SIDE);
    (up(w), up(h))
}

/// The host's folder of drawings, outside every theme folder.
pub fn root() -> Option<PathBuf> {
    crate::settings::config_dir().map(|c| c.join("splash-cache"))
}

/// The SVG's hash, as its drawings' folder names it.
fn hash(svg: &[u8]) -> String {
    crate::settings_repos::sha256(svg).iter().take(16).map(|x| format!("{x:02x}")).collect()
}

/// The folder for the drawings of theme `id`'s SVG `svg` (its bytes) under `root`.
pub fn folder(root: &Path, id: &str, svg: &[u8]) -> PathBuf {
    root.join(format!("{id}-{}", hash(svg)))
}

/// Where a drawing at `size` is kept in `folder`.
pub fn cached(folder: &Path, (w, h): (u32, u32)) -> PathBuf {
    folder.join(format!("{w}x{h}.png"))
}

/// An SVG's bytes, within MAX_SVG.
fn read_svg(svg: &Path) -> Option<Vec<u8>> {
    std::fs::metadata(svg).ok().filter(|m| m.is_file() && m.len() <= MAX_SVG).and_then(|_| std::fs::read(svg).ok())
}

/// Notes in `folder` the SVG its drawings are of, for `prune`.
fn record(folder: &Path, svg: &Path) {
    let _ = std::fs::write(folder.join("source"), svg.to_string_lossy().as_bytes());
}

/// Removes from `root` every folder of drawings but `keep` whose SVG is gone or changed (its theme removed or edited).
pub fn prune(root: &Path, keep: Option<&Path>) {
    let busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = entry.path();
        if Some(dir.as_path()) == keep || busy.contains(&dir) {
            continue;
        }
        let source = std::fs::read_to_string(dir.join("source")).ok();
        let name = entry.file_name().to_string_lossy().into_owned();
        let current = source.and_then(|s| read_svg(Path::new(&s))).is_some_and(|b| name.ends_with(&format!("-{}", hash(&b))));
        if !current {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// The helper's side: draws the SVG at `args[0]` into a PNG at `args[1]`, fitted within `args[2]` by `args[3]`
/// pixels. 0 when drawn, else 2.
pub fn helper(args: &[String]) -> i32 {
    if !limit_self() {
        return 2;
    }
    let [svg, out, w, h] = args else { return 2 };
    let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) else { return 2 };
    match read_svg(Path::new(svg)).and_then(|b| draw(&b, w, h)) {
        Some(png) if std::fs::write(out, &png).is_ok() => 0,
        _ => 2,
    }
}

/// The helper's own limits, set before it reads anything: no core file, CPU time and file size; on Linux its address
/// space too (false when it cannot be read: the helper then draws nothing). The parent's memory poll holds on every
/// system. An abort (a stack or allocation overflow) exits at once, so macOS writes no crash report for it.
fn limit_self() -> bool {
    #[cfg(unix)]
    {
        extern "C" fn aborted(_: libc::c_int) {
            // SAFETY: _exit is async-signal-safe.
            unsafe { libc::_exit(2) }
        }
        // SAFETY: a handler that only calls _exit.
        unsafe { libc::signal(libc::SIGABRT, aborted as *const () as libc::sighandler_t) };
        let set = |what, n: u64| {
            let limit = libc::rlimit { rlim_cur: n as libc::rlim_t, rlim_max: n as libc::rlim_t };
            // SAFETY: setrlimit on this process with a filled struct.
            unsafe { libc::setrlimit(what, &limit) };
        };
        set(libc::RLIMIT_CORE, 0);
        set(libc::RLIMIT_CPU, TIME_LIMIT.as_secs() + 1);
        set(libc::RLIMIT_FSIZE, 64 << 20);
        #[cfg(target_os = "linux")]
        {
            // The address space it has now (the program and its libraries mapped), and the memory limit on top, twice
            // over for what is reserved but not used.
            let now = std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok());
            // SAFETY: sysconf with a valid name.
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
            let Some(pages) = now else { return false };
            set(libc::RLIMIT_AS, pages * page + 2 * MEMORY_LIMIT);
        }
    }
    true
}

/// An SVG drawn fitted within `w` by `h` pixels, as a PNG; None when it cannot be.
fn draw(svg: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    if svg.starts_with(b"\x1f\x8b") || !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return None;
    }
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_font_data(INTER_REGULAR.to_vec());
    fonts.load_font_data(INTER_BOLD.to_vec());
    fonts.set_sans_serif_family("Inter");
    fonts.set_serif_family("Inter");
    fonts.set_monospace_family("Inter");
    fonts.set_cursive_family("Inter");
    fonts.set_fantasy_family("Inter");
    let options = usvg::Options {
        font_family: "Inter".into(),
        fontdb: std::sync::Arc::new(fonts),
        // Pictures embedded in the file are drawn (within the limits); another file's are not read.
        image_href_resolver: usvg::ImageHrefResolver { resolve_data: usvg::ImageHrefResolver::default_data_resolver(), resolve_string: Box::new(|_, _| None) },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_data(svg, &options).ok()?;
    let size = tree.size().scale_to(tiny_skia::Size::from_wh(w as f32, h as f32)?).to_int_size();
    let mut pixmap = tiny_skia::Pixmap::new(size.width().min(w), size.height().min(h))?;
    let scale = tiny_skia::Transform::from_scale(pixmap.width() as f32 / tree.size().width(), pixmap.height() as f32 / tree.size().height());
    resvg::render(&tree, scale, &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

/// The helper started on one drawing.
fn command(svg: &Path, out: &Path, (w, h): (u32, u32)) -> Command {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut c = Command::new(exe);
    // No environment of the UI's: nothing it holds is the helper's business.
    c.env_clear();
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        c.env("SystemRoot", root);
    }
    if let Some(dir) = out.parent() {
        c.current_dir(dir);
    }
    // Tests: the test program runs the helper through its own test of that name.
    #[cfg(test)]
    c.args(["splash::tests::helper_entry", "--exact", "--nocapture", "--test-threads=1"]).env("OSCAIRN_SPLASH_JOB", [svg.as_os_str(), out.as_os_str(), w.to_string().as_ref(), h.to_string().as_ref()].join(std::ffi::OsStr::new("\n")));
    #[cfg(not(test))]
    c.arg("--draw-splash").arg(svg).arg(out).arg(w.to_string()).arg(h.to_string());
    c
}

/// The memory the process `child` uses now, in bytes; None when it cannot be read.
fn memory(child: &std::process::Child) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let resident = std::fs::read_to_string(format!("/proc/{}/statm", child.id())).ok().and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok());
        // SAFETY: sysconf with a valid name.
        resident.map(|r| r * unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64)
    }
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: the info for a child this process holds, into a struct of the flavor asked for.
        let ok = unsafe { libc::proc_pid_rusage(child.id() as libc::c_int, libc::RUSAGE_INFO_V2, &mut info as *mut _ as *mut libc::rusage_info_t) } == 0;
        ok.then_some(info.ri_phys_footprint)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the counters of a child this process holds, into a struct of the size given.
        let ok = unsafe { GetProcessMemoryInfo(child.as_raw_handle() as _, &mut counters, counters.cb) } != 0;
        ok.then_some(counters.PagefileUsage as u64)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = child;
        None
    }
}

/// Draws `svg` fitted within `size` into a PNG at `out`, in the helper: written whole or not at all; its folder notes
/// `source` as the SVG it is of (the installed theme's, where `svg` is a copy being installed). Blocks for up to
/// TIME_LIMIT, so it is never called on the UI's thread.
pub fn draw_contained(svg: &Path, source: &Path, out: &Path, size: (u32, u32)) -> Result<(), &'static str> {
    let dir = out.parent().ok_or("Cannot write the theme splash")?;
    BUSY.lock().unwrap_or_else(|e| e.into_inner()).push(dir.to_path_buf());
    let drawn = std::fs::create_dir_all(dir).map_err(|_| "Cannot write the theme splash").and_then(|()| {
        record(dir, source);
        run_helper(svg, out, size)
    });
    let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = busy.iter().position(|d| d == dir) {
        busy.remove(at);
    }
    drawn
}

fn run_helper(svg: &Path, out: &Path, size: (u32, u32)) -> Result<(), &'static str> {
    use std::io::Read;
    let size = (size.0.clamp(1, MAX_SIDE), size.1.clamp(1, MAX_SIDE));
    let part = out.with_extension("part");
    let _ = std::fs::remove_file(&part);
    let mut c = command(svg, &part, size);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let child = {
        // As the apps' host spawns: never while it holds a descriptor not yet marked close-on-exec.
        #[cfg(unix)]
        let _held = crate::apps::host::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
        c.spawn()
    };
    let mut child = child.map_err(|_| "Cannot start drawing the theme splash")?;
    let mut err = child.stderr.take();
    let said = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(e) = err.as_mut() {
            let _ = e.take(4096).read_to_string(&mut text);
            let _ = std::io::copy(e, &mut std::io::sink());
        }
        text
    });
    let start = Instant::now();
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if start.elapsed() > TIME_LIMIT => break Err("Theme splash SVG takes too long to draw"),
            // Memory that cannot be read ends the drawing (unless the helper has just ended), never the limit.
            Ok(None) => match memory(&child) {
                Some(m) if m > MEMORY_LIMIT => break Err("Theme splash SVG needs too much memory to draw"),
                Some(_) => std::thread::sleep(Duration::from_millis(5)),
                None => match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    _ => break Err("Theme splash SVG cannot be measured while it is drawn"),
                },
            },
            Err(_) => break Err("Theme splash SVG cannot be drawn"),
        }
    };
    if ended.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let said = said.join().unwrap_or_default();
    let drawn = ended.and_then(|s| if s.success() { Ok(()) } else { Err("Theme splash SVG cannot be drawn") }).and_then(|()| {
        let bytes = std::fs::read(&part).map_err(|_| "Theme splash SVG cannot be drawn")?;
        let (w, h) = crate::theme::png_size(&bytes).ok_or("Theme splash SVG cannot be drawn")?;
        if (1..=size.0).contains(&w) && (1..=size.1).contains(&h) {
            std::fs::rename(&part, out).map_err(|_| "Cannot write the theme splash")
        } else {
            Err("Theme splash SVG cannot be drawn")
        }
    });
    if let Err(why) = drawn {
        let _ = std::fs::remove_file(&part);
        let said = said.trim();
        if !said.is_empty() {
            eprintln!("oscairn: {why}: {said}");
        }
    }
    drawn
}

/// The theme shown now (`id`) has its splash in `svg` (None: no SVG splash), for `show`; drawings of SVGs gone or
/// changed are removed.
pub fn set_shown(id: &str, svg: Option<PathBuf>) {
    let root = root();
    let shown = svg.zip(root.as_deref()).and_then(|(svg, root)| Some((folder(root, id, &read_svg(&svg)?), svg)));
    if let Some(root) = &root {
        prune(root, shown.as_ref().map(|(f, _)| f.as_path()));
    }
    SHOWN.with(|s| *s.borrow_mut() = shown.map(|(f, svg)| (svg, f)));
}

/// Whether the PNG at `png`'s header says it fits within `size`.
fn fits(png: &Path, size: (u32, u32)) -> bool {
    use std::io::Read;
    let mut head = Vec::with_capacity(24);
    let read = std::fs::File::open(png).and_then(|f| f.take(24).read_to_end(&mut head)).is_ok();
    read && crate::theme::png_size(&head).is_some_and(|(w, h)| (1..=size.0).contains(&w) && (1..=size.1).contains(&h))
}

/// The drawing at `png`, if its header says it fits within `size`: checked before anything decodes it.
pub fn usable(png: &Path, size: (u32, u32)) -> Option<slint::Image> {
    fits(png, size).then(|| slint::Image::load_from_path(png).ok()).flatten()
}

/// Draws `svg` at `size` into its place in `folder`, unless that failed before (remembered there, so a theme that
/// cannot be drawn at a window's size does not run the helper again at every apply).
pub fn draw_cached(svg: &Path, folder: &Path, size: (u32, u32)) -> Result<(), &'static str> {
    let png = cached(folder, size);
    let failed = png.with_extension("failed");
    if failed.exists() {
        return Err("Theme splash SVG cannot be drawn");
    }
    let drawn = draw_contained(svg, svg, &png, size);
    if drawn.is_err() {
        let _ = std::fs::write(&failed, b"");
    }
    drawn
}

/// The window's size class, for `show`; None before it has a size.
pub fn window_class(window: &crate::Shell) -> Option<(u32, u32)> {
    use slint::ComponentHandle;
    let physical = window.window().size();
    (physical.width != 0 && physical.height != 0).then(|| class(physical.width, physical.height))
}

/// The splash of the theme shown, in `window`: its drawing at the window's size class if there is one, else none
/// until it is drawn, in a thread, and shown then.
pub fn show(window: &crate::Shell) {
    use slint::ComponentHandle;
    let Some(size) = window_class(window) else { return };
    // Kept for an install, which draws at the size of the window last shown.
    SCREEN.store(u64::from(size.0) << 32 | u64::from(size.1), std::sync::atomic::Ordering::Relaxed);
    let Some((svg, folder)) = SHOWN.with(|s| s.borrow().clone()) else { return };
    let png = cached(&folder, size);
    let image = usable(&png, size);
    let g = window.global::<crate::Theme>();
    g.set_has_splash_image(image.is_some());
    g.set_splash_image(image.unwrap_or_default());
    if png.is_file() {
        if fits(&png, size) {
            return;
        }
        // Not what the helper draws (its header out of bounds): removed and drawn again.
        let _ = std::fs::remove_file(&png);
    }
    {
        let mut drawing = DRAWING.lock().unwrap_or_else(|e| e.into_inner());
        if drawing.contains(&png) {
            return;
        }
        drawing.push(png.clone());
    }
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let drawn = draw_cached(&svg, &folder, size).is_ok();
        DRAWING.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| *p != png);
        if drawn && fits(&png, size) {
            let _ = weak.upgrade_in_event_loop(|w| show(&w));
        }
    });
}

#[cfg(test)]
pub(crate) mod tests;
