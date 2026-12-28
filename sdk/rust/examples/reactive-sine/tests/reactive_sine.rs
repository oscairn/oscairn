// SPDX-License-Identifier: MIT
use oscairn_example_reactive_sine::clap_entry;
use oscairn_plugin::clap_sys::process::{CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP};
use oscairn_plugin::testing::{Harness, Send};

const ID: &std::ffi::CStr = c"org.oscairn.example.reactive-sine";

fn peak(out: &[Vec<f32>]) -> f32 {
    out.iter().flatten().fold(0.0, |m, &x| m.max(x.abs()))
}

#[test]
fn a_note_plays_releases_ends_and_sleeps() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 480).unwrap();
    let mut out = vec![vec![0.0; 480]; 2];
    assert_eq!(h.process(&mut [], &mut out, &[]).0, CLAP_PROCESS_SLEEP, "silent with no note");
    assert_eq!(peak(&out), 0.0);
    let (status, _) = h.process(&mut [], &mut out, &[Send::NoteOn { time: 100, id: 1, key: 69, velocity: 1.0 }]);
    assert_eq!(status, CLAP_PROCESS_CONTINUE);
    assert!(out[0][..100].iter().all(|&x| x == 0.0), "nothing before the note's sample");
    assert!(peak(&out) > 0.1);
    h.process(&mut [], &mut out, &[Send::NoteOff { time: 0, id: 1, key: 69 }]);
    let (mut ends, mut blocks) = (Vec::new(), 0);
    loop {
        let (status, sent) = h.process(&mut [], &mut out, &[]);
        ends.extend_from_slice(sent);
        if status == CLAP_PROCESS_SLEEP {
            break;
        }
        blocks += 1;
        assert!(blocks < 100, "never slept");
    }
    assert!((25..=35).contains(&blocks), "{blocks} blocks of release");
    assert_eq!(ends.len(), 1);
    assert_eq!((ends[0].id, ends[0].key), (1, 69));
}

#[test]
fn the_ui_channel_reports_voice_state() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 256).unwrap();
    let mut out = vec![vec![0.0; 256]; 2];
    h.process(&mut [], &mut out, &[]);
    let (writes, last) = h.ui_written();
    assert!(writes > 0 && f32::from_ne_bytes(last.unwrap().1[0..4].try_into().unwrap()) == 0.0, "a silent block reports zero peak");
    h.process(&mut [], &mut out, &[Send::NoteOn { time: 0, id: 1, key: 60, velocity: 0.8 }]);
    let (writes, last) = h.ui_written();
    assert!(writes > 0, "the channel was written to");
    let (channel, bytes) = last.unwrap();
    assert_eq!(channel, 1);
    assert_eq!(bytes.len(), 4, "one float: peak level");
    let peak = f32::from_ne_bytes(bytes[0..4].try_into().unwrap());
    assert!(peak > 0.0, "peak output is above zero while the note sounds");
}

#[test]
fn a_reused_instance_sounds_as_a_fresh_one() {
    let render = |h: &mut Harness| {
        let mut out = vec![vec![0.0; 256]; 2];
        h.process(&mut [], &mut out, &[Send::NoteOn { time: 3, id: 1, key: 57, velocity: 0.8 }]);
        out
    };
    let mut fresh = Harness::new(&clap_entry, ID, 48000.0, 256).unwrap();
    let first = render(&mut fresh);
    let mut used = Harness::new(&clap_entry, ID, 48000.0, 256).unwrap();
    render(&mut used);
    let p = used.plugin();
    // SAFETY: CLAP's reset, between blocks.
    unsafe { p.reset.unwrap()(p) };
    assert_eq!(render(&mut used), first);
}
