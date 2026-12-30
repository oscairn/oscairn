// SPDX-License-Identifier: MIT
//! Tests `gui::Controls::performance()` (RFC 0048 step 7a, #398) and proves flooding performance
//! events on the audio thread allocates nothing and never blocks while the UI thread reads.

use oscairn_plugin::clap_sys::ext::gui::{clap_plugin_gui, CLAP_EXT_GUI};
use oscairn_plugin::gui::{Controls, Editor, Gui, Parent};
use oscairn_plugin::testing::{Harness, Send};
use oscairn_plugin::{entry, AudioPort, Block, Descriptor, Event, Host, MainThread, NotePort, Param, Plugin};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};

struct CountingAlloc;
thread_local! {
    static FORBID: Cell<bool> = const { Cell::new(false) };
}
static RT_ALLOCS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: delegates directly to `System` while counting any allocation on a thread with `FORBID` set.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if FORBID.with(Cell::get) {
            RT_ALLOCS.fetch_add(1, Relaxed);
        }
        // SAFETY: delegates directly to the system allocator with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if FORBID.with(Cell::get) {
            RT_ALLOCS.fetch_add(1, Relaxed);
        }
        // SAFETY: delegates directly to the system allocator with the caller's pointer and layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

fn forbid_allocation<R>(f: impl FnOnce() -> R) -> R {
    FORBID.with(|b| b.set(true));
    let out = f();
    FORBID.with(|b| b.set(false));
    out
}

static CAPTURED: Mutex<Option<Controls>> = Mutex::new(None);

struct NoopEditor;
impl Editor for NoopEditor {
    fn size(&self) -> (u32, u32) {
        (320, 200)
    }
    fn attach(&mut self, _: Parent) -> Result<(), String> {
        Ok(())
    }
    fn show(&mut self, _: bool) -> bool {
        true
    }
}

struct PerfMain;
impl MainThread for PerfMain {
    fn editor(&self, _: bool, controls: Controls) -> Option<Box<dyn Editor>> {
        *CAPTURED.lock().unwrap() = Some(controls);
        Some(Box::new(NoopEditor))
    }
}

struct PerfPlugin;
impl Plugin for PerfPlugin {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.perf", name: c"Perf", ..Descriptor::DEFAULT };
    const PARAMS: &'static [Param] = &[];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const GUI: Gui = Gui { embedded: false, floating: true };
    fn new(_: Host) -> Self {
        PerfPlugin
    }
    fn main_thread(&self) -> Option<Arc<dyn MainThread>> {
        Some(Arc::new(PerfMain))
    }
    fn event(&mut self, _: &Event, _: &mut Block) {}
    fn render(&mut self, _: &mut Block) {}
}

entry!(PerfPlugin);

#[test]
fn performance_tap_tracks_notes_wheels_pedals_transport_and_flood_allocates_nothing() {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        std::env::set_var("DISPLAY", ":0");
    }
    let mut h = Harness::new(&clap_entry, c"test.perf", 48000.0, 64).unwrap();
    // SAFETY: CLAP_EXT_GUI returns a valid clap_plugin_gui table for this plugin.
    let g = unsafe { h.extension::<clap_plugin_gui>(CLAP_EXT_GUI.to_bytes_with_nul()) }.unwrap();
    let destroy = g.destroy.unwrap();
    // SAFETY: valid plugin pointer and null API for floating mode on the main thread.
    assert!(unsafe { g.create.unwrap()(h.plugin(), null(), true) });
    let controls = CAPTURED.lock().unwrap().take().unwrap();
    let mut out = vec![vec![0.0f32; 64], vec![0.0f32; 64]];

    // Feed note-on, wheels, pedals, and transport in one block.
    let ev_list = [
        Send::Transport { time: 0, tempo: 132.0 },
        Send::Midi { time: 0, data: [0x90, 60, 100] },
        Send::Midi { time: 0, data: [0x90, 64, 80] },
        Send::Midi { time: 0, data: [0xe0, 0x00, 0x60] }, // pitch bend 12288
        Send::Midi { time: 0, data: [0xb0, 1, 64] },      // mod wheel
        Send::Midi { time: 0, data: [0xb0, 64, 127] },    // sustain
        Send::Midi { time: 0, data: [0xb0, 11, 96] },     // expression
        Send::Midi { time: 0, data: [0xb0, 4, 32] },      // foot
    ];
    h.process(&mut [], &mut out, &ev_list);

    let snap = controls.performance();
    assert!(snap.is_held(60) && snap.is_held(64) && !snap.is_held(62));
    assert_eq!(snap.last_note, Some((64, 80, true)));
    assert_eq!(snap.pitch_bend, Some(12288));
    assert_eq!(snap.mod_wheel, Some(64));
    assert_eq!(snap.sustain, Some(127));
    assert_eq!(snap.expression, Some(96));
    assert_eq!(snap.foot, Some(32));
    assert!(snap.playing);
    assert!((snap.tempo - 132.0).abs() < 1e-6);

    // Note off releases C4, E4 stays held.
    h.process(&mut [], &mut out, &[Send::Midi { time: 0, data: [0x80, 60, 0] }]);
    let snap = controls.performance();
    assert!(!snap.is_held(60) && snap.is_held(64));
    assert_eq!(snap.last_note, Some((60, 0, false)));

    // CLAP reset clears held keys so notes do not stay stuck lit if a DAW resets mid-note.
    // SAFETY: valid active plugin pointer on the audio/test thread.
    unsafe { h.plugin().reset.unwrap()(h.plugin()) };
    assert!(!controls.performance().is_held(64), "reset must clear held keys");

    // Stress flood: 200 blocks x 100 events on the audio thread with forbid_allocation while UI reads concurrently.
    let flood: Vec<Send> = (0..100u8)
        .map(|i| match i % 4 {
            0 => Send::Midi { time: 0, data: [0x90, i % 120, 90] },
            1 => Send::Midi { time: 0, data: [0x80, i % 120, 0] },
            2 => Send::Midi { time: 0, data: [0xe0, 0, i & 127] },
            _ => Send::Midi { time: 0, data: [0xb0, 1, i & 127] },
        })
        .collect();
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let reader_controls = controls.clone();
    let reader = std::thread::spawn(move || {
        let mut reads = 0usize;
        while !flag.load(Acquire) {
            let s = reader_controls.performance();
            assert!(s.tempo.is_finite());
            reads += 1;
        }
        reads
    });

    RT_ALLOCS.store(0, Relaxed);
    for _ in 0..200 {
        forbid_allocation(|| {
            h.process(&mut [], &mut out, &flood);
        });
    }
    done.store(true, Release);
    let reads = reader.join().unwrap();
    assert!(reads > 0, "UI reader ran concurrently");
    assert_eq!(RT_ALLOCS.load(Relaxed), 0, "audio thread must perform zero allocations during performance flood");

    // SAFETY: destroys the editor created above on the main thread.
    unsafe { destroy(h.plugin()) };
}
