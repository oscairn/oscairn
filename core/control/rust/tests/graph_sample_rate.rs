// SPDX-License-Identifier: AGPL-3.0-or-later
//! A new sample rate (the audio device's changed): every plugin is activated again at it, in the engine and in workers, keeping
//! its state, and never while it processes. As core/engine/tests/sample_rate.cpp drove it, rendered offline.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, placements, GraphRig, Home, Res};
use oscairn_engine_core::transport::Transport;
use oscairn_engine_core::Event;

const BLOCK: usize = 256;
const BEND_RANGE: u32 = 9;

/// 0.5 s of key 57 held from the start, at `rate`; the frequency from 0.3 s on.
fn pitch(g: &mut GraphRig, rate: f64) -> f64 {
    g.transport = Transport::new(rate, 120.0);
    g.transport.set_playing(false);
    let mut out = Vec::new();
    for pos in (0..(rate / 2.0) as usize).step_by(BLOCK) {
        let first = if pos == 0 { vec![Event::note(true, 57, 100.0 / 127.0, 0, 0, 0)] } else { vec![] };
        let (ok, l, _) = g.block(BLOCK, &first);
        if !ok {
            return 0.0;
        }
        out.extend(l);
    }
    g.block(BLOCK, &[Event::note(false, 57, 0.0, 0, 0, 0)]); // released, so the next render starts from silence
    let crossings: Vec<f64> = ((rate * 0.3) as usize..out.len()).filter(|&i| out[i - 1] < 0.0 && out[i] >= 0.0).map(|i| i as f64 - 1.0 + f64::from(out[i - 1]) / f64::from(out[i - 1] - out[i])).collect();
    if crossings.len() < 2 { 0.0 } else { rate * (crossings.len() - 1) as f64 / (crossings[crossings.len() - 1] - crossings[0]) }
}

#[test]
fn the_synth_plays_220_hz_at_every_rate_in_the_engine_and_in_a_worker_and_keeps_its_parameters() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-sample-rate")?;
    for (name, worker, hosts) in placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        // Offline: a worker's block waits for it, so a loaded machine cannot silence one.
        let mut g = GraphRig::new(48000.0, BLOCK as u32)?;
        g.graph.set_offline(true)?;
        let node = g.plug(&synth, "", &[])?;
        assert_eq!(g.host(node).in_worker(), name == "workers", "{name}: placed as asked");
        g.host(node).set_parameter(BEND_RANGE, 12.0);
        for rate in [48000.0, 44100.0, 96000.0, 48000.0] {
            g.graph.set_sample_rate(rate)?;
            let f = pitch(&mut g, rate);
            assert!((f / 220.0 - 1.0).abs() < 0.002, "{name}: key 57 is 220 Hz at {rate} Hz: {f}");
            assert_eq!(g.host(node).parameter_value(BEND_RANGE), 12.0, "{name}: the Pitch bend range set before the change is kept");
        }
    }
    place("", 0);
    Ok(())
}

/// The kick fixture's diagnostics, which its module exports.
#[cfg(unix)] // dlopen
#[allow(unsafe_code)] // dlopen and dlsym, for the fixture's own exports
mod fixture {
    use std::ffi::{c_void, CString};
    pub struct Diagnostics {
        pub thread_errors: unsafe extern "C" fn() -> i32,
        pub activated_rate: unsafe extern "C" fn() -> f64,
        pub block_process: unsafe extern "C" fn(),
        pub entered_process: unsafe extern "C" fn() -> bool,
        pub release_process: unsafe extern "C" fn(),
    }
    pub fn open(path: &str) -> Option<Diagnostics> {
        let path = CString::new(path).ok()?;
        // SAFETY: a path we made; the module stays loaded for the process, as the plugin host's is.
        let module = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW) };
        if module.is_null() {
            return None;
        }
        let symbol = |name: &str| -> Option<*mut c_void> {
            let name = CString::new(name).ok()?;
            // SAFETY: a loaded module and a name we made.
            let p = unsafe { libc::dlsym(module, name.as_ptr()) };
            (!p.is_null()).then_some(p)
        };
        // SAFETY: the fixture exports these five with exactly these signatures (core/clap-host/tests/Fixture.cpp).
        unsafe {
            Some(Diagnostics {
                thread_errors: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(symbol("fixture_thread_errors")?),
                activated_rate: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> f64>(symbol("fixture_activated_rate")?),
                block_process: std::mem::transmute::<*mut c_void, unsafe extern "C" fn()>(symbol("fixture_block_process")?),
                entered_process: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> bool>(symbol("fixture_entered_process")?),
                release_process: std::mem::transmute::<*mut c_void, unsafe extern "C" fn()>(symbol("fixture_release_process")?),
            })
        }
    }
}

#[cfg(unix)] // the fixture is opened with dlopen
#[allow(unsafe_code)] // calls into the fixture's exports
#[test]
fn every_plugin_is_activated_again_at_the_new_rate_and_never_while_it_processes() -> Res {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
    let Some([path]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-sample-rate-fixture")?;
    place("", 0);
    let d = fixture::open(&path).ok_or("the fixture's diagnostics")?;
    // SAFETY (all calls below): the fixture's own counters and gates, safe from any thread.
    let g = GraphRig::new(48000.0, BLOCK as u32)?;
    let GraphRig { mut audio, mut graph, .. } = g;
    let node = graph.add(&path, "org.kick.test.synth")?;
    graph.connect_notes(oscairn_engine_core::graph::GRAPH_INPUT, node, &[]).map_err(|r| r.0.to_owned())?;
    graph.connect_audio(&oscairn_engine_core::graph::Connection { from: (node, 0, 0), to: (oscairn_engine_core::graph::GRAPH_OUTPUT, 0, 0), channels: 1, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())?;
    graph.commit(false).map_err(|r| r.0.to_owned())?;
    assert_eq!(unsafe { (d.activated_rate)() }, 48000.0, "the fixture activates at 48 kHz");
    let render = |audio: &mut oscairn_engine_core::graph::GraphAudio| {
        let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]);
        audio.begin_block();
        audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], BLOCK as u32, None, &[], None);
    };
    // A thread renders blocks all along, as an audio device does, while the rate changes.
    let (stop, blocks) = (AtomicBool::new(false), AtomicU64::new(0));
    std::thread::scope(|scope| -> Res {
        let renderer = scope.spawn(|| {
            while !stop.load(SeqCst) {
                render(&mut audio);
                blocks.fetch_add(1, SeqCst);
            }
        });
        let changed = (|| -> Res {
            for i in 0..50 {
                let rate = if i % 2 == 1 { 48000.0 } else { 44100.0 };
                graph.set_sample_rate(rate)?;
                assert_eq!(unsafe { (d.activated_rate)() }, rate, "the fixture activates again at {rate} Hz");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Ok(())
        })();
        stop.store(true, SeqCst);
        renderer.join().map_err(|_| "the renderer panicked")?;
        changed
    })?;
    assert!(blocks.load(SeqCst) > 0, "blocks rendered during the changes");
    // A block inside the plugin: the change, on the main thread as CLAP requires, waits for it.
    unsafe { (d.block_process)() };
    let (changed, early, during) = (AtomicBool::new(false), AtomicBool::new(false), AtomicU64::new(0));
    std::thread::scope(|scope| -> Res {
        let inside = scope.spawn(|| {
            render(&mut audio);
        });
        while !unsafe { (d.entered_process)() } {
            std::thread::yield_now();
        }
        let releaser = scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            during.store(unsafe { (d.activated_rate)() }.to_bits(), SeqCst);
            early.store(changed.load(SeqCst), SeqCst);
            unsafe { (d.release_process)() };
        });
        let result = graph.set_sample_rate(96000.0);
        changed.store(true, SeqCst);
        releaser.join().map_err(|_| "the releaser panicked")?;
        inside.join().map_err(|_| "the block panicked")?;
        result.map_err(|e| e.to_string())
    })?;
    assert!(!early.load(SeqCst) && f64::from_bits(during.load(SeqCst)) == 48000.0, "a change waits for the block inside the plugin");
    assert_eq!(unsafe { (d.activated_rate)() }, 96000.0, "and then activates the plugin at the new rate");
    assert_eq!(unsafe { (d.thread_errors)() }, 0, "no CLAP thread rule broken (activate on the main thread, never while processing)");
    Ok(())
}
