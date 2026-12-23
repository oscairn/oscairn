// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's control socket as the shell serves it (src/main.rs: `AudioEngine::run`, `LocalServer::watch` waking its control loop,
//! `LocalServer::poll` after every wake and tick), on a null audio device: a request is answered as soon as it arrives, not at the
//! next 5 ms service tick; what one client changes reaches the others at once; and an idle engine does not spin. What pump.cpp
//! asked of the C++ shell's Pump.
#![cfg(unix)]

use oscairn_audio_host::audio_host::{AudioEngine, Backend};
use oscairn_audio_host::channel_map::{AudioConfiguration, AudioPort};
use oscairn_audio_host::null_backend::{Device, NullBackend};
use oscairn_control::{JsonRpc, LocalClient, LocalServer, Session};
use oscairn_engine_core::graph::Port;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Whether timings are only roughly held (core/test-support/relaxed.h): a CI runner.
fn relaxed() -> bool {
    std::env::var("CI").is_ok_and(|v| !v.is_empty())
}

fn cpu_seconds() -> f64 {
    // SAFETY: getrusage fills the struct it is given.
    let use_ = unsafe {
        let mut use_ = std::mem::zeroed::<libc::rusage>();
        libc::getrusage(libc::RUSAGE_SELF, &mut use_);
        use_
    };
    let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    seconds(use_.ru_utime) + seconds(use_.ru_stime)
}

#[derive(Default)]
struct Measured {
    trips: Vec<f64>,
    pushed: Option<f64>,
    idle: Option<f64>,
    failure: Option<String>,
}

fn client(path: &std::path::Path, measured: &Mutex<Measured>) -> Result<(), String> {
    let call = |c: &mut LocalClient, method: &str, params: &str| c.call(method, params, Duration::from_secs(10)).map_err(|e| format!("{method}: {e}"));
    let (mut a, mut b) = (LocalClient::new(), LocalClient::new());
    a.connect(path).map_err(|e| e.to_string())?;
    b.connect(path).map_err(|e| e.to_string())?;
    call(&mut b, "subscribe", r#"{"topics":["controls.changed"]}"#)?;
    // Round trips, spaced so they fall anywhere in the service tick (a fixed generator: the same spacing every run).
    let mut random = 7u32;
    for _ in 0..200 {
        let began = Instant::now();
        call(&mut a, "transport.get", "{}")?;
        measured.lock().map_err(|e| e.to_string())?.trips.push(began.elapsed().as_secs_f64() * 1e3);
        random = random.wrapping_mul(1_103_515_245).wrapping_add(12345);
        std::thread::sleep(Duration::from_micros(500 + u64::from(random >> 16) % 5000));
    }
    // What a changes, b hears: from a's request to b's notification.
    b.poll().map_err(|e| e.to_string())?;
    b.take_notifications();
    std::thread::sleep(Duration::from_millis(50)); // past the 60 Hz interval
    let began = Instant::now();
    a.send("master.set", r#"{"level":0.25,"pan":0}"#, Duration::from_secs(10)).map_err(|e| e.to_string())?;
    let mut heard = false;
    while !heard && began.elapsed() < Duration::from_secs(2) {
        b.poll().map_err(|e| e.to_string())?;
        heard = b.take_notifications().iter().any(|m| m.contains("\"level\":0.25"));
        if heard {
            measured.lock().map_err(|e| e.to_string())?.pushed = Some(began.elapsed().as_secs_f64() * 1e3);
        } else {
            std::thread::sleep(Duration::from_micros(50));
        }
    }
    // Idle, with both clients connected: what the process spends.
    let (cpu, wall) = (cpu_seconds(), Instant::now());
    std::thread::sleep(Duration::from_secs(2));
    measured.lock().map_err(|e| e.to_string())?.idle = Some(100.0 * (cpu_seconds() - cpu) / wall.elapsed().as_secs_f64());
    Ok(())
}

#[test]
fn the_socket_answers_at_once_tells_the_others_and_idles() -> Result<(), String> {
    let folder = std::env::temp_dir().join(format!("oscairn-pump-{}", std::process::id()));
    oscairn_control::local_transport::make_private_directory(&folder).map_err(|e| e.to_string())?; // the socket's folder is the user's alone
    std::env::set_var("OSCAIRN_DATA_HOME", &folder); // never the user's
    std::env::set_var("OSCAIRN_CONFIG_HOME", &folder);
    let socket = folder.join("control.sock");
    let device = Device { name: "Studio".into(), rates: vec![48000.0], sizes: vec![128], channels: 2 };
    let backend = NullBackend::new(vec![device], Vec::new(), true);
    let mut engine = AudioEngine::new(AudioConfiguration::default(), None, Some(Backend::Null(backend)), |rate, frames, layout| {
        let ports = |ports: &[AudioPort]| ports.iter().map(|p| Port { id: p.id, channels: p.channels }).collect();
        Session::with_layout(rate, frames, ports(&layout.inputs), ports(&layout.outputs))
    })?;
    let mut server = LocalServer::new();
    server.listen(&socket).map_err(|e| e.to_string())?;
    let waker = engine.control_loop();
    server.watch(move || waker.wake()).map_err(|e| e.to_string())?;
    let (done, measured) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Measured::default())));
    let thread = {
        let (done, measured, socket) = (done.clone(), measured.clone(), socket.clone());
        std::thread::spawn(move || {
            if let Err(e) = client(&socket, &measured) {
                if let Ok(mut m) = measured.lock() {
                    m.failure = Some(e);
                }
            }
            done.store(true, SeqCst);
        })
    };
    // The shell's own loop: the session serviced every 5 ms on this thread, then the server polled; a request wakes it.
    engine.run(|| done.load(SeqCst), |engine| engine.with_session(|session| server.poll(session, u64::try_from(oscairn_engine_core::process::steady_ns()).unwrap_or(0))));
    thread.join().map_err(|_| "the client thread panicked".to_string())?;
    let level = engine.with_session(|s| JsonRpc::new().dispatch(s, br#"{"jsonrpc":"2.0","id":1,"method":"graph.get","params":{}}"#)).unwrap_or_default();
    drop(server);
    let _ = std::fs::remove_dir_all(&folder);

    let mut m = measured.lock().map_err(|e| e.to_string())?;
    if let Some(e) = m.failure.take() {
        return Err(format!("client: {e}"));
    }
    m.trips.sort_by(f64::total_cmp);
    let (median, pushed, idle) = (m.trips.get(m.trips.len() / 2).copied().unwrap_or(f64::MAX), m.pushed, m.idle);
    println!("round trip: median {median:.3} ms, worst {:.3} ms over {} requests; change heard after {pushed:?} ms; idle {idle:?}% CPU", m.trips.last().copied().unwrap_or(0.0), m.trips.len());
    assert_eq!(m.trips.len(), 200);
    let pushed = pushed.ok_or("what one client changes does not reach the others")?;
    let idle = idle.ok_or("the idle CPU is not measured")?;
    if !relaxed() {
        assert!(median < 1.0, "a request is answered as soon as it arrives, not at the next 5 ms tick: median {median} ms");
        assert!(pushed < 2.0, "what one client changes reaches the others at once: {pushed} ms");
        assert!(idle < 50.0, "an idle engine does not spin: {idle}% CPU");
    }
    assert!(level.contains(r#""master":{"level":0.25"#), "the change applied: {level}");
    Ok(())
}
