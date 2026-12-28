// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-engine (RFC 0049): the command line, the lease, the control socket and the main loop around `AudioEngine` on the Session.
// shortcut: the lease (--managed, flock) is POSIX's; the desktop app does not use it. Port it with LockFileEx when one does.

#[macro_use(eprintln)]
extern crate oscairn_control;

#[cfg(unix)]
mod lease;
mod options;

#[cfg(unix)]
use lease::EngineLease;
use options::{Options, HELP};
use oscairn_audio_host::audio_host::{contain_callback_panics, AudioEngine};
use oscairn_audio_host::channel_map::{AudioLayout, AudioPort};
use oscairn_audio_host::{preinstalled_folder::preinstalled_folder, web_transport};
use oscairn_control::local_transport::{socket_pair, UnixStream};
use oscairn_control::session::RecordError;
use oscairn_control::start::finish_reset_and_restore;
use oscairn_control::{repository, LocalServer, Session};
use oscairn_engine_core::graph::Port;
use oscairn_engine_core::{join_engine_cgroup, placement_policy, process, set_placement_policy};
use oscairn_hosts_common::executable::executable_file;
use oscairn_hosts_common::profile::{read_profile, Profile};
use oscairn_hosts_common::session_setup::{apply_device_profile, configuration_folder, read_capture_seconds, set_up_session};
use std::io::Write;
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

static STOPPING: AtomicBool = AtomicBool::new(false);

// The core's profiles abort (core/Cargo.toml), which would make one panic in a block the end of the sound: CMake builds this
// program with CARGO_PROFILE_RELEASE_PANIC=unwind (../CMakeLists.txt).
#[cfg(all(panic = "abort", not(debug_assertions)))]
compile_error!("the engine contains a panic in its audio callback only if it unwinds: build it with CARGO_PROFILE_RELEASE_PANIC=unwind");

fn main() -> ExitCode {
    contain_callback_panics();
    process::ignore_tick_signal();
    let mut options = match Options::parse(std::env::args_os().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            let _ = writeln!(std::io::stdout(), "{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    // The desktop's profile (--device-profile desktop, as the app gives it): the block, the compute environment and the
    // reliability level, as a device's image passes them itself. Before the memory policy below, which reads the level.
    let profile = match device_profile(&mut options) {
        Ok(profile) => profile,
        Err(e) => {
            eprintln!("oscairn-engine: {e}");
            return ExitCode::from(2);
        }
    };
    stop_on_signals();
    #[cfg(windows)]
    {
        if let Err(e) = stop_on_event() {
            eprintln!("oscairn-engine: no stop event; only Ctrl-C ends it: {e}");
        }
        if options.managed {
            eprintln!("oscairn-engine: --managed is not supported on Windows yet");
            return ExitCode::from(2);
        }
    }
    process::disable_transparent_huge_pages("oscairn-engine"); // the workers it starts inherit it
    // RFC 0035: on the audio cores before any thread or worker starts, so all of them are there.
    let missed = process::apply_cpu_policy();
    if !missed.is_empty() {
        eprintln!("oscairn-engine: {missed}");
    }
    join_engine_cgroup();
    // RFC 0025: at instrument and above, locked and last in the out-of-memory order (not -1000: it may be the leak).
    let missed = process::apply_memory_policy(-999);
    if !missed.is_empty() && std::env::var_os("OSCAIRN_RELIABILITY").is_some() {
        eprintln!("oscairn-engine: {missed}");
    }
    place_plugins();
    match run(options, profile.as_ref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let level = if std::env::var_os("OSCAIRN_LOG_DIR").is_some() { "<3>" } else { "" }; // an error to the log reader (RFC 0038)
            eprintln!("{level}oscairn-engine: {e}");
            ExitCode::FAILURE
        }
    }
}

fn device_profile(options: &mut Options) -> Result<Option<Profile>, String> {
    if options.audio.profile.is_empty() {
        return Ok(None);
    }
    let profile = read_profile(&options.audio.profile)?;
    apply_device_profile(&mut options.audio, &profile, &executable_file())?;
    Ok(Some(profile))
}

fn stop_on_signals() {
    extern "C" fn stop(_: libc::c_int) {
        STOPPING.store(true, SeqCst);
    }
    let handler = stop as extern "C" fn(libc::c_int);
    for signal in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: a handler that only stores an atomic.
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
}

/// No SIGTERM on Windows: the desktop app asks this process to stop through its event (ui/src/desktop.rs, ask_to_stop).
#[cfg(windows)]
fn stop_on_event() -> std::io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
    let name: Vec<u16> = format!("Local\\oscairn-stop-{}\0", std::process::id()).encode_utf16().collect();
    // SAFETY: a NUL-ended name that outlives the call; a manual-reset event, not yet set.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
    if event.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: just made, no one else's.
    let event = unsafe { OwnedHandle::from_raw_handle(event) };
    std::thread::Builder::new().name("stop event".into()).spawn(move || {
        // SAFETY: the event, open for as long as this thread waits on it.
        if unsafe { WaitForSingleObject(event.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
            STOPPING.store(true, SeqCst); // the main loop sees it at its next 5 ms tick
        }
    })?;
    Ok(())
}

/// A program beside this one, else where it was built.
fn helper(name: &str, built: Option<&str>) -> Option<PathBuf> {
    let beside = executable_file().with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    [Some(beside), built.map(PathBuf::from)].into_iter().flatten().find(|p| p.is_file())
}

/// RFC 0010: every plugin in a worker process. OSCAIRN_PLUGIN_WORKER overrides the one found; set but empty, plugins run in
/// the engine. RFC 0005: a plugin's presets are listed in the scan helper, never on this process's control thread.
fn place_plugins() {
    let mut policy = placement_policy();
    if std::env::var_os("OSCAIRN_PLUGIN_WORKER").is_none() {
        match helper("oscairn-plugin-worker", option_env!("OSCAIRN_PLUGIN_WORKER_PATH")) {
            Some(worker) => policy.worker = worker.to_string_lossy().into_owned(),
            None => eprintln!("oscairn-engine: no plugin worker found; plugins run in the engine"),
        }
    }
    if policy.scan.is_empty() {
        if let Some(scan) = helper("oscairn-plugin-scan", option_env!("OSCAIRN_PLUGIN_SCAN_PATH")) {
            policy.scan = scan.to_string_lossy().into_owned();
        }
    }
    set_placement_policy(policy);
}

/// Where the plugins are: --plugins, else plugins/ beside this program (the macOS app, the build), lib/clap beside its folder
/// (an install), else where it was built.
fn plugin_folder(asked: &str) -> PathBuf {
    if !asked.is_empty() {
        return asked.into();
    }
    let program = executable_file();
    let folder = program.parent().unwrap_or(Path::new(""));
    let installed = folder.parent().unwrap_or(Path::new("")).join("lib/clap");
    [folder.join("plugins"), installed].into_iter().find(|p| p.is_dir()).unwrap_or_else(|| option_env!("OSCAIRN_PLUGIN_DIR").unwrap_or_default().into())
}

fn message(e: RecordError) -> String {
    use RecordError::*;
    let (Invalid(m) | Memory(m) | Busy(m) | Retro(m) | Drive(m) | Other(m)) = e;
    m
}

/// The Session on the device's rate and channels: the startup Performance, and what the profile sets up.
fn session(rate: f64, frames: u32, layout: &AudioLayout, plugins: &Path, profile: Option<&Profile>) -> Result<Session, String> {
    let ports = |ports: &[AudioPort]| ports.iter().map(|p| Port { id: p.id, channels: p.channels }).collect();
    let names = |ports: &[AudioPort]| ports.iter().map(|p| p.name.clone()).collect();
    let mut session = Session::startup(rate, frames, ports(&layout.inputs), ports(&layout.outputs), names(&layout.inputs), names(&layout.outputs), plugins).map_err(|e| format!("the session did not start: {e}"))?;
    session.use_own_assets();
    if let Some(profile) = profile {
        // The setup that holds whichever UI runs: the budget, memory classes, repositories and capture, from the profile and
        // the user's settings. A UI sends only its own memory (memory.shell).
        let done = set_up_session(&mut session, profile, 0)
            .and_then(|()| session.record_retro(read_capture_seconds(&configuration_folder()?, profile), &[]).map_err(message));
        if let Err(e) = done {
            eprintln!("oscairn: session setup from the profile: {e}");
        }
    }
    Ok(session)
}

fn run(options: Options, profile: Option<&Profile>) -> Result<(), String> {
    let Options { socket, plugins, managed, startup, play, standalone, standalone_id, audio } = options;
    let endpoint = Path::new(&socket);
    #[cfg(unix)]
    let _lease = managed.then(|| EngineLease::new(endpoint)).transpose()?;
    for said in finish_reset_and_restore(&configuration_folder()?)? {
        eprintln!("oscairn-engine: {said}");
    }
    repository::set_transport(web_transport::transport());
    let plugins = plugin_folder(&plugins);
    let mut engine = AudioEngine::new(audio, profile.map(|p| &p.base), None, |rate, frames, layout| session(rate, frames, layout, &plugins, profile))?;
    // RFC 0031: the packages that come with the release, installed once per release as jobs.
    engine.with_session(|session| session.preinstall(&preinstalled_folder(&executable_file()))).map_err(|e| format!("preinstalled packages: {e}"))?;
    let mut server = LocalServer::new();
    server.listen(endpoint).map_err(|e| e.to_string())?;
    let waker = engine.control_loop();
    server.watch(move || waker.wake()).map_err(|e| format!("the control socket is not watched: {e}"))?;
    let _ = writeln!(std::io::stdout(), "oscairn-engine: listening on {socket}");
    // Open until the end: the server answers on it, though nothing reads the reply (the engine logs why one did not open).
    let _asked = if managed || startup || play || !standalone.is_empty() { None } else { reopen_last(&mut server) };
    if !standalone.is_empty() {
        // A standalone that cannot open its one plugin has nothing to be.
        engine.with_session(|session| session.new_standalone(&standalone, &standalone_id)).map_err(|e| format!("the standalone's plugin {standalone}: {e}"))?;
    }
    if play {
        engine.with_session(|session| session.set_playing(true)); // the startup Performance's sequencer, which an open would stop
    }
    let stopping = || STOPPING.load(SeqCst);
    engine.run(stopping, |engine| {
        if stopping() {
            return;
        }
        engine.with_session(|session| server.poll(session, u64::try_from(process::steady_ns()).unwrap_or(0)));
        // A managed engine stops when its UIs have quit normally (crashes leave it running), checked after this poll's
        // requests, so a window just opening keeps it.
        if managed && server.released() {
            STOPPING.store(true, SeqCst);
        }
    });
    Ok(())
}

/// The Performance last open, asked for as a client would, so the server answers the others while it loads.
fn reopen_last(server: &mut LocalServer) -> Option<UnixStream> {
    let mut ask = || -> std::io::Result<Option<UnixStream>> {
        let (theirs, mut ours) = socket_pair()?;
        if !server.adopt(theirs) {
            return Ok(None);
        }
        ours.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"performance.reopen\",\"params\":{}}\n")?;
        ours.shutdown(Shutdown::Write)?; // the server answers, then lets the connection go
        Ok(Some(ours))
    };
    ask().unwrap_or_else(|e| {
        eprintln!("oscairn-engine: the last Performance is not reopened: {e}");
        None
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use oscairn_audio_host::audio_host::AudioEngine;
    use oscairn_control::session::{ControlInput, ControlInputKind};
    use oscairn_control::JsonRpc;
    use std::time::{Duration, Instant};

    /// panel_startup_test: the engine started as `oscairn-fantom-start` starts it, on the null device and the startup Performance, with or
    /// without --device-profile fantom-07: its control groups and what slider 1's messages (analog 9, 0 to 127) play, as the panel's
    /// sink plays them (`controller_control`, by identity).
    fn started(profile: Option<&str>, plugins: &Path) -> (usize, usize, f64) {
        let mut args = vec!["--socket", "unused.sock", "--audio", "null"];
        args.extend(profile.map(|p| ["--device-profile", p]).into_iter().flatten());
        let mut options = Options::parse(args.into_iter().map(Into::into)).unwrap().unwrap();
        let profile = device_profile(&mut options).unwrap();
        let mut engine = AudioEngine::new(options.audio, profile.as_ref().map(|p| &p.base), None, |rate, frames, layout| {
            session(rate, frames, layout, plugins, profile.as_ref())
        })
        .unwrap();
        let until = Instant::now() + Duration::from_millis(50);
        engine.run(|| Instant::now() >= until, |_| {});
        let got = engine.with_session(|s| JsonRpc::new().dispatch(s, br#"{"jsonrpc":"2.0","id":1,"method":"controllers.get","params":{}}"#)).unwrap_or_default();
        let list = got.split("\"positions\":[").nth(1).and_then(|r| r.split(']').next()).unwrap_or_default();
        let groups = if list.is_empty() { 0 } else { list.split(',').count() };
        // Slider 1 bottom to top and back to the middle, as the owner moved it.
        let sweep: Vec<i32> = (0..=127).step_by(8).chain([127]).chain((64..=120).rev().step_by(8)).collect();
        let played = engine.with_session(|s| sweep.iter().filter(|&&v| s.controller_control("fader:1", ControlInput { kind: ControlInputKind::Absolute, value: f64::from(v) / 127.0 })).count());
        let until = Instant::now() + Duration::from_millis(100);
        engine.run(|| Instant::now() >= until, |_| {});
        let level = engine.with_session(|s| s.parts().iter().find(|p| p.name == "Synth").map_or(-1.0, |p| p.level));
        (groups, played, level)
    }

    #[test]
    fn the_engine_alone_plays_slider_1_on_the_synth_parts_level_only_with_its_profile() {
        let Some(plugins) = std::env::var_os("OSCAIRN_TEST_PLUGINS").filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGINS not set: skipped");
            return;
        };
        let folder = std::env::temp_dir().join(format!("oscairn-panel-startup-{}", std::process::id()));
        oscairn_control::local_transport::make_private_directory(&folder).unwrap();
        std::env::set_var("OSCAIRN_DATA_HOME", &folder);
        std::env::set_var("OSCAIRN_CONFIG_HOME", &folder);
        let before = started(None, Path::new(&plugins));
        assert_eq!((before.0, before.1), (0, 0), "started without the app, the engine had no control groups, so fader:1 played nothing");
        assert!((before.2 - 1.0).abs() < 1e-9, "and the Synth part stayed at {}", before.2);
        let after = started(Some("fantom-07"), Path::new(&plugins));
        assert_eq!(after.0, 18, "with --device-profile fantom-07, the profile's 18 groups");
        assert!(after.1 > 0 && (after.2 - 64.0 / 127.0).abs() < 1e-6, "slider 1 picked up at the top and plays the Synth part's level, down to 64 of 127: {} ({} moves played)", after.2, after.1);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The way this system's desktop app asks: SIGTERM, or on Windows the event it opens by this process's number.
    #[test]
    fn stops_when_it_is_asked() {
        stop_on_signals();
        #[cfg(windows)]
        stop_on_event().unwrap();
        assert!(!STOPPING.load(SeqCst));
        #[cfg(unix)]
        // SAFETY: a signal whose handler was just set.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};
            let name: Vec<u16> = format!("Local\\oscairn-stop-{}\0", std::process::id()).encode_utf16().collect();
            // SAFETY: a NUL-ended name that outlives the call.
            let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
            assert!(!event.is_null(), "{}", std::io::Error::last_os_error());
            // SAFETY: just opened; the test's end closes it.
            assert_ne!(unsafe { SetEvent(event) }, 0);
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !STOPPING.load(SeqCst) {
            assert!(std::time::Instant::now() < until, "asked to stop, it goes on");
            std::thread::yield_now();
        }
    }
}
