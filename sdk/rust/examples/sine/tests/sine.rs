// SPDX-License-Identifier: MIT
use oscairn_example_sine::clap_entry;
use oscairn_plugin::clap_sys::process::{CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP};
use oscairn_plugin::sys::{oscairn_plugin_voice_budget, OSCAIRN_EXT_VOICE_BUDGET, OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2};
use oscairn_plugin::testing::{Harness, Send};
use oscairn_plugin::VoiceNote;

const ID: &std::ffi::CStr = c"org.oscairn.example.sine";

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
    // Released (300 ms by default): sounding until its release ends, then a NOTE_END and sleep.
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
fn a_choke_fades_in_3_ms_and_says_so() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 480).unwrap();
    let mut out = vec![vec![0.0; 480]; 2];
    h.process(&mut [], &mut out, &[Send::NoteOn { time: 0, id: 5, key: 64, velocity: 1.0 }]);
    let (status, sent) = h.process(&mut [], &mut out, &[Send::Choke { time: 0, id: 5, key: 64 }]);
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].id, sent[0].key), (5, 64));
    assert!((143..=145).contains(&sent[0].time), "3 ms at 48 kHz: {}", sent[0].time);
    assert_eq!(status, CLAP_PROCESS_SLEEP);
    assert!(out[0][150..].iter().all(|&x| x == 0.0));
    assert!(out[0][..100].iter().any(|&x| x != 0.0), "a fade, not a cut");
}

#[test]
fn midi_notes_play_too() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 256).unwrap();
    let mut out = vec![vec![0.0; 256]; 2];
    h.process(&mut [], &mut out, &[Send::Midi { time: 0, data: [0x90, 60, 100] }]);
    assert!(peak(&out) > 0.05);
    h.process(&mut [], &mut out, &[Send::Midi { time: 0, data: [0x80, 60, 0] }]);
    let mut blocks = 0;
    while h.process(&mut [], &mut out, &[]).0 != CLAP_PROCESS_SLEEP {
        blocks += 1;
        assert!(blocks < 200);
    }
}

#[test]
fn voice_budget_gives_up_the_oldest_voices() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 256).unwrap();
    // SAFETY: the voice budget's table type, for both IDs.
    let budget = *unsafe { h.extension::<oscairn_plugin_voice_budget>(OSCAIRN_EXT_VOICE_BUDGET) }.unwrap();
    // SAFETY: as above.
    assert!(unsafe { h.extension::<oscairn_plugin_voice_budget>(OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2) }.is_none(), "draft 1 only");
    assert!(budget.importance.is_none());
    let p: *const _ = h.plugin();
    // SAFETY: the plugin's calls on this, its audio thread, between blocks.
    assert!(unsafe { budget.honors_volume.unwrap()(p) });
    let mut out = vec![vec![0.0; 256]; 2];
    let notes: Vec<Send> = (0..4).map(|i| Send::NoteOn { time: i * 10, id: i as i32, key: 60 + i as i16, velocity: 1.0 }).collect();
    h.process(&mut [], &mut out, &notes);
    let report = |h: &Harness| {
        let mut cost = -1.0;
        let mut notes = [VoiceNote { note_id: 0, port_index: 0, channel: 0, key: 0, voices: 0, loudness: 0.0 }; 8];
        // SAFETY: as above.
        let (n, m) = unsafe { (budget.active_voices.unwrap()(h.plugin(), &mut cost), budget.notes.unwrap()(h.plugin(), notes.as_mut_ptr(), 8)) };
        assert_eq!(n, m);
        notes[..m as usize].iter().map(|n| n.note_id).collect::<Vec<_>>()
    };
    assert_eq!(report(&h), [0, 1, 2, 3]);
    // A limit of two: the two oldest are faded and ended in the next block.
    // SAFETY: as above.
    unsafe { budget.set_limits.unwrap()(p, 2, std::ptr::null(), 0) };
    let (_, sent) = h.process(&mut [], &mut out, &[]);
    let mut ended: Vec<i32> = sent.iter().map(|e| e.id).collect();
    ended.sort();
    assert_eq!(ended, [0, 1]);
    assert_eq!(report(&h), [2, 3]);
    // A new note at the limit gives up the oldest again.
    let (_, _) = h.process(&mut [], &mut out, &[Send::NoteOn { time: 0, id: 9, key: 72, velocity: 1.0 }]);
    h.process(&mut [], &mut out, &[]);
    assert_eq!(report(&h), [9, 3]);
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
