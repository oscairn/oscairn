// SPDX-License-Identifier: MIT
//! oscairn.ui-channel through the table a host reads: the channels as declared, a message to the UI written from
//! render through the host, and one from the UI received by the main-thread object while blocks run.
// Every unsafe call here: a table the header gives for its id, on a live plugin, with values of our own that live
// through the call.
#![allow(clippy::undocumented_unsafe_blocks)]
use oscairn_plugin::testing::Harness;
use oscairn_plugin::*;
use std::ffi::CStr;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

const LEVEL: u32 = 7;
const SELECT: u32 = 8;

/// The main thread's side: the last float the UI sent, as bits.
#[derive(Default)]
struct Selected(AtomicU32);
impl MainThread for Selected {
    fn ui_receive(&self, id: u32, data: &[u8]) {
        if let (SELECT, Ok(bits)) = (id, <[u8; 4]>::try_from(data)) {
            self.0.store(u32::from_ne_bytes(bits), Relaxed);
        }
    }
}

struct Meter {
    host: Host,
    selected: Arc<Selected>,
    blocks: f32,
}
impl Plugin for Meter {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.meter", name: c"Meter", ..Descriptor::DEFAULT };
    const UI_CHANNELS: &'static [UiChannel] = &[
        UiChannel { id: LEVEL, name: "level", to_plugin: false, queue: false, floats: true, max_size: 8, max_rate: 30 },
        UiChannel { id: SELECT, name: "select", to_plugin: true, queue: true, floats: true, max_size: 4, max_rate: 10 },
    ];
    fn new(host: Host) -> Self {
        Meter { host, selected: Arc::default(), blocks: 0.0 }
    }
    fn main_thread(&self) -> Option<Arc<dyn MainThread>> {
        Some(self.selected.clone())
    }
    fn render(&mut self, block: &mut Block) {
        if block.frames() == 0 {
            return; // the crate's run after the last event; one write a block
        }
        self.blocks += 1.0;
        if self.host.ui_is_open(LEVEL) {
            self.host.ui_write_floats(LEVEL, &[self.blocks, f32::from_bits(self.selected.0.load(Relaxed))]);
        }
    }
}

struct Plain;
impl Plugin for Plain {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.plain", name: c"Plain", ..Descriptor::DEFAULT };
    fn new(_: Host) -> Self {
        Plain
    }
    fn render(&mut self, _: &mut Block) {}
}

oscairn_plugin::entry!(Meter, Plain);

fn table(h: &Harness) -> Option<&sys::oscairn_plugin_ui_channel> {
    unsafe { h.extension::<sys::oscairn_plugin_ui_channel>(sys::OSCAIRN_EXT_UI_CHANNEL) }
}

#[test]
fn channels_are_declared_written_from_render_and_received_on_the_main_thread() {
    let plain = Harness::new(&clap_entry, c"test.plain", 48000.0, 64).unwrap();
    assert!(table(&plain).is_none(), "no channels, no extension");

    let mut h = Harness::new(&clap_entry, c"test.meter", 48000.0, 64).unwrap();
    let t = *table(&h).unwrap();
    let p = h.plugin();
    assert_eq!(unsafe { t.count.unwrap()(p) }, 2);
    let mut info = sys::oscairn_ui_channel_info::default();
    assert!(unsafe { t.get.unwrap()(p, 1, &mut info) });
    let name = unsafe { CStr::from_ptr(info.name.as_ptr()) };
    assert_eq!(
        (info.id, name.to_str().unwrap(), info.direction, info.kind, info.type_, info.max_size, info.max_rate),
        (SELECT, "select", sys::oscairn_ui_channel_direction::OSCAIRN_UI_CHANNEL_TO_PLUGIN, sys::oscairn_ui_channel_kind::OSCAIRN_UI_CHANNEL_QUEUE, sys::oscairn_ui_channel_type::OSCAIRN_UI_CHANNEL_FLOATS, 4, 10)
    );
    assert!(!unsafe { t.get.unwrap()(p, 2, &mut info) }, "no third channel");

    let floats = |b: &[u8]| -> Vec<f32> { b.chunks_exact(4).map(|c| f32::from_ne_bytes(c.try_into().unwrap())).collect() };
    let mut out = vec![vec![0.0; 64]; 2];
    h.process(&mut [], &mut out, &[]);
    assert_eq!(h.ui_written().1.map(|(id, b)| (id, floats(&b))), Some((LEVEL, vec![1.0, 0.0])), "written from render");
    unsafe { t.receive.unwrap()(h.plugin(), SELECT, 0.25f32.to_ne_bytes().as_ptr().cast(), 4) };
    h.process(&mut [], &mut out, &[]);
    assert_eq!(h.ui_written().1.map(|(_, b)| floats(&b)), Some(vec![2.0, 0.25]), "the UI's message reached the block");
    assert_eq!(h.ui_written().0, 2, "one write a block");
}
