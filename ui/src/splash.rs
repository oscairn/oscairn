// SPDX-License-Identifier: AGPL-3.0-or-later
//! Theme splash SVGs (#653), drawn once, outside the UI: by this program run as a helper
//! (`oscairn-ui --draw-splash SVG PNG WIDTH HEIGHT`), fitted within the window's pixels and saved as a PNG beside the
//! theme (`.splash/<name>-<width>x<height>.png`). The UI only ever shows that PNG, never the SVG.
//!
//! What an SVG costs to draw is not bounded by its file's size, so the helper runs with a time limit, a memory limit
//! (polled by this side on every system, and on Linux its address space limited too), no core file and a CPU-time
//! limit; an abort or a kill ends only the helper. It reads nothing but the SVG: a compressed file and pictures from
//! other files are refused, and text is drawn with the UI's own font (Inter), so it looks the same everywhere. A
//! drawing that fails leaves no PNG; one written half by a helper that was killed is removed.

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

const INTER_REGULAR: &[u8] = include_bytes!("../../hosts/common/themes/oscairn-dark/fonts/Inter-Regular.ttf");
const INTER_BOLD: &[u8] = include_bytes!("../../hosts/common/themes/oscairn-dark/fonts/Inter-Bold.ttf");

/// The window size last seen, packed (width << 32 | height); 0 before any.
static SCREEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The drawings under way, so one is not started twice.
static DRAWING: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

thread_local! {
    /// The SVG of the theme shown, if its splash is one.
    static SHOWN: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// The size to draw at: the last window's, within MAX_SIDE.
pub fn screen() -> (u32, u32) {
    match SCREEN.load(std::sync::atomic::Ordering::Relaxed) {
        0 => FALLBACK,
        s => ((s >> 32) as u32, s as u32),
    }
}

/// Where `svg`'s drawing at `size` is kept.
pub fn cached(svg: &Path, (w, h): (u32, u32)) -> PathBuf {
    let stem = svg.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    svg.with_file_name(".splash").join(format!("{stem}-{w}x{h}.png"))
}

/// The helper's side: draws the SVG at `args[0]` into a PNG at `args[1]`, fitted within `args[2]` by `args[3]`
/// pixels. 0 when drawn, else 2.
pub fn helper(args: &[String]) -> i32 {
    limit_self();
    let [svg, out, w, h] = args else { return 2 };
    let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) else { return 2 };
    let bytes = std::fs::metadata(svg).ok().filter(|m| m.is_file() && m.len() <= MAX_SVG).and_then(|_| std::fs::read(svg).ok());
    match bytes.and_then(|b| draw(&b, w, h)) {
        Some(png) if std::fs::write(out, &png).is_ok() => 0,
        _ => 2,
    }
}

/// The helper's own limits, set before it reads anything: no core file, CPU time and file size; on Linux its address
/// space too. The parent's memory poll holds on every system.
fn limit_self() {
    #[cfg(unix)]
    {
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
            if let Some(pages) = now {
                set(libc::RLIMIT_AS, pages * page + 2 * MEMORY_LIMIT);
            }
        }
    }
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
    // Tests: the test program runs the helper through its own test of that name.
    #[cfg(test)]
    c.args(["splash::tests::helper_entry", "--exact", "--nocapture", "--test-threads=1"]).env("OSCAIRN_SPLASH_JOB", [svg.as_os_str(), out.as_os_str(), w.to_string().as_ref(), h.to_string().as_ref()].join(std::ffi::OsStr::new("\n")));
    #[cfg(not(test))]
    c.arg("--draw-splash").arg(svg).arg(out).arg(w.to_string()).arg(h.to_string());
    c
}

/// The memory the process `child` uses now, in bytes (0 when it cannot be read).
fn memory(child: &std::process::Child) -> u64 {
    #[cfg(target_os = "linux")]
    {
        let resident = std::fs::read_to_string(format!("/proc/{}/statm", child.id())).ok().and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok());
        // SAFETY: sysconf with a valid name.
        resident.unwrap_or(0) * unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64
    }
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: the info for a child this process holds, into a struct of the flavor asked for.
        let ok = unsafe { libc::proc_pid_rusage(child.id() as libc::c_int, libc::RUSAGE_INFO_V2, &mut info as *mut _ as *mut libc::rusage_info_t) } == 0;
        if ok {
            info.ri_phys_footprint
        } else {
            0
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the counters of a child this process holds, into a struct of the size given.
        let ok = unsafe { GetProcessMemoryInfo(child.as_raw_handle() as _, &mut counters, counters.cb) } != 0;
        if ok {
            counters.PagefileUsage as u64
        } else {
            0
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = child;
        0
    }
}

/// Draws `svg` fitted within `size` into a PNG at `out`, in the helper: written whole or not at all. Blocks for up to
/// TIME_LIMIT, so it is never called on the UI's thread.
pub fn draw_contained(svg: &Path, out: &Path, size: (u32, u32)) -> Result<(), &'static str> {
    use std::io::Read;
    let size = (size.0.clamp(1, MAX_SIDE), size.1.clamp(1, MAX_SIDE));
    let dir = out.parent().ok_or("Cannot write the theme splash")?;
    std::fs::create_dir_all(dir).map_err(|_| "Cannot write the theme splash")?;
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
            Ok(None) if memory(&child) > MEMORY_LIMIT => break Err("Theme splash SVG needs too much memory to draw"),
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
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

/// The theme shown now has its splash in `svg` (None: no SVG splash), for `show`.
pub fn set_shown(svg: Option<PathBuf>) {
    SHOWN.with(|s| *s.borrow_mut() = svg);
}

/// The splash of the theme shown, in `window`: its drawing at the window's size if there is one, else none until it
/// is drawn, in a thread, and shown then.
pub fn show(window: &crate::Shell) {
    use slint::ComponentHandle;
    let physical = window.window().size();
    if physical.width == 0 || physical.height == 0 {
        return;
    }
    let size = (physical.width.min(MAX_SIDE), physical.height.min(MAX_SIDE));
    // Kept for an install, which draws at the size of the window last shown.
    SCREEN.store(u64::from(size.0) << 32 | u64::from(size.1), std::sync::atomic::Ordering::Relaxed);
    let Some(svg) = SHOWN.with(|s| s.borrow().clone()) else { return };
    let png = cached(&svg, size);
    let image = slint::Image::load_from_path(&png).ok();
    let g = window.global::<crate::Theme>();
    g.set_has_splash_image(image.is_some());
    g.set_splash_image(image.unwrap_or_default());
    if png.is_file() {
        return;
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
        let drawn = draw_contained(&svg, &png, size).is_ok();
        DRAWING.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| *p != png);
        if drawn {
            let _ = weak.upgrade_in_event_loop(|w| show(&w));
        }
    });
}

#[cfg(test)]
pub(crate) mod tests;
