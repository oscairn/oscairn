// SPDX-License-Identifier: MIT
//! `oscairn.widget-data` (RFC 0051) through the table a host reads: the feeds listed, read within the host's buffer
//! and the feed's length, and a change told from the audio thread.
// Every unsafe call here: the table widget-data.h gives for its id, on a live plugin, with buffers of our own that live
// through the call.
#![allow(clippy::undocumented_unsafe_blocks)]
use oscairn_plugin::testing::Harness;
use oscairn_plugin::*;
use std::ffi::CStr;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

const CURVE: u32 = 5;
const STEPS: u32 = 9;

/// The numbers the main thread reads: the audio thread's step count, by an atomic.
#[derive(Default)]
struct Shared {
    step: AtomicU32,
}
impl MainThread for Shared {
    fn feed_read(&self, id: u32, out: &mut [f32]) -> usize {
        match id {
            CURVE => {
                out.iter_mut().zip([0.0, 0.5, 1.0, 0.25]).for_each(|(o, v)| *o = v);
                4
            }
            STEPS => {
                out.fill(self.step.load(Relaxed) as f32);
                9000 // more than it has room for: the crate gives the host no more than the buffer holds
            }
            _ => 0,
        }
    }
}

struct Feeds {
    host: Host,
    shared: Arc<Shared>,
}
impl Plugin for Feeds {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.feeds", name: c"Feeds", ..Descriptor::DEFAULT };
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const FEEDS: &'static [Feed] = &[
        Feed { id: CURVE, name: "curve", max_length: 4, follows_state: false },
        Feed { id: STEPS, name: "steps", max_length: 8, follows_state: true },
        Feed { id: 11, name: "a name far longer than the sixty-three bytes a feed's name may have", max_length: 1, follows_state: false },
    ];
    fn new(host: Host) -> Self {
        Feeds { host, shared: Arc::default() }
    }
    fn main_thread(&self) -> Option<Arc<dyn MainThread>> {
        Some(self.shared.clone())
    }
    fn render(&mut self, _: &mut Block) {
        self.shared.step.fetch_add(1, Relaxed);
        self.host.feed_changed(STEPS);
    }
}

struct Plain;
impl Plugin for Plain {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.plain", name: c"Plain", ..Descriptor::DEFAULT };
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    fn new(_: Host) -> Self {
        Plain
    }
    fn render(&mut self, _: &mut Block) {}
}

oscairn_plugin::entry!(Feeds, Plain);

fn table(h: &Harness) -> sys::oscairn_plugin_widget_data {
    *unsafe { h.extension::<sys::oscairn_plugin_widget_data>(sys::OSCAIRN_EXT_WIDGET_DATA) }.expect("widget-data offered")
}

#[test]
fn feeds_are_listed_and_read_within_their_length() {
    let mut h = Harness::new(&clap_entry, c"test.feeds", 48000.0, 64).unwrap();
    let x = table(&h);
    let p = h.plugin();
    unsafe {
        assert_eq!(x.feed_count.unwrap()(p), 3);
        let mut listed = vec![];
        for i in 0..4 {
            let mut info = sys::oscairn_feed_info::default();
            if x.feed.unwrap()(p, i, &mut info) {
                listed.push((info.id, CStr::from_ptr(info.name.as_ptr()).to_str().unwrap().to_owned(), info.max_length, info.follows));
            }
        }
        let follows =
            |state| if state { sys::oscairn_feed_follows::OSCAIRN_FEED_FOLLOWS_STATE } else { sys::oscairn_feed_follows::OSCAIRN_FEED_FOLLOWS_PARAMETERS };
        // The name too long for the header is left out, not cut to one another feed may have.
        assert_eq!(listed, [(CURVE, "curve".to_owned(), 4, follows(false)), (STEPS, "steps".to_owned(), 8, follows(true))]);
        assert!(!x.feed.unwrap()(p, 0, null_mut()));

        let read = x.feed_read.unwrap();
        let mut out = [-1f32; 16];
        assert_eq!(read(p, CURVE, out.as_mut_ptr(), 16), 4);
        assert_eq!(out[..5], [0.0, 0.5, 1.0, 0.25, -1.0]);
        // A buffer shorter than the feed: only what fits.
        let mut out = [-1f32; 16];
        assert_eq!(read(p, CURVE, out.as_mut_ptr(), 2), 2);
        assert_eq!(out[..3], [0.0, 0.5, -1.0]);
        // A plugin that says it wrote more than it had room for: the feed's length, and nothing past it touched.
        let mut out = [-1f32; 16];
        assert_eq!(read(p, STEPS, out.as_mut_ptr(), 16), 8);
        assert_eq!(out[8], -1.0);
        // No such feed, no buffer, no room.
        assert_eq!(read(p, 77, out.as_mut_ptr(), 16), 0);
        assert_eq!(read(p, CURVE, null_mut(), 16), 0);
        assert_eq!(read(p, CURVE, out.as_mut_ptr(), 0), 0);
    }

    // A block changes the state feed and says so from the audio thread.
    assert_eq!(h.feed_changed(), None);
    let mut outputs = vec![vec![0.0; 8]; 2];
    h.process(&mut [], &mut outputs, &[]);
    assert_eq!(h.feed_changed(), Some(STEPS));
    let mut out = [0f32; 8];
    assert_eq!(unsafe { x.feed_read.unwrap()(h.plugin(), STEPS, out.as_mut_ptr(), 8) }, 8);
    assert_eq!(out, [1.0; 8]);
}

#[test]
fn a_plugin_without_feeds_offers_no_widget_data() {
    let h = Harness::new(&clap_entry, c"test.plain", 48000.0, 64).unwrap();
    assert!(unsafe { h.extension::<sys::oscairn_plugin_widget_data>(sys::OSCAIRN_EXT_WIDGET_DATA) }.is_none());
}
