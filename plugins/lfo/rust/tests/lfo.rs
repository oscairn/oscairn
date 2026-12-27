// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Rust LFO through its exported entry, as a host loads it: its parameter table and value texts, its
//! extensions, processing all shapes and modes, hostile parameter values and notes, and no state extension
//! (its state is its parameter values, as plugins/lfo/lfo.cpp's is).
use oscairn_lfo::clap_entry;
use oscairn_plugin::clap_sys::ext::note_ports::{
    clap_plugin_note_ports, CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI,
};
use oscairn_plugin::clap_sys::ext::params::{clap_param_info, clap_plugin_params, CLAP_EXT_PARAMS};
use oscairn_plugin::clap_sys::process::CLAP_PROCESS_CONTINUE;
use oscairn_plugin::sys;
use oscairn_plugin::testing::{Harness, Send};
use std::ffi::{c_char, CStr};

mod common;
use common::{midi, note_off, note_on, param, transport, OutputHost, RawEvent, SPACE};

const ID: &CStr = c"org.oscairn.lfo";

fn params(h: &Harness) -> &clap_plugin_params {
    // SAFETY: the extension id and table type CLAP gives for it.
    unsafe { h.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()) }
        .expect("clap.params")
}

fn info(h: &Harness, index: u32) -> Option<clap_param_info> {
    let p = params(h);
    // SAFETY: clap_param_info is plain old data, all zeros valid.
    let mut i: clap_param_info = unsafe { std::mem::zeroed() };
    // SAFETY: the live plugin and our info structure.
    let ok = unsafe { (p.get_info.expect("get_info"))(h.plugin(), index, &mut i) };
    ok.then_some(i)
}

fn value(h: &Harness, id: u32) -> f64 {
    let mut v = 0.0;
    // SAFETY: the live plugin and our out value.
    assert!(unsafe { (params(h).get_value.expect("get_value"))(h.plugin(), id, &mut v) });
    v
}

fn to_text(h: &Harness, id: u32, v: f64) -> Option<String> {
    let p = params(h);
    let mut buf = [0 as c_char; 256];
    // SAFETY: the live plugin and our buffer.
    let ok = unsafe {
        (p.value_to_text.expect("value_to_text"))(
            h.plugin(),
            id,
            v,
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    };
    if !ok {
        return None;
    }
    // SAFETY: the plugin NUL-terminates within the buffer.
    Some(
        unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned(),
    )
}

fn from_text(h: &Harness, id: u32, text: &CStr) -> Option<f64> {
    let p = params(h);
    let mut v = 0.0;
    // SAFETY: the live plugin and our NUL-terminated text and out value.
    let ok =
        unsafe { (p.text_to_value.expect("text_to_value"))(h.plugin(), id, text.as_ptr(), &mut v) };
    ok.then_some(v)
}

fn name(info: &clap_param_info) -> String {
    // SAFETY: the plugin NUL-terminates the fixed array.
    unsafe { CStr::from_ptr(info.name.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

#[test]
fn parameter_table_matches_the_cpp_plugin() {
    let h = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    // SAFETY: the live plugin's params count.
    assert_eq!(unsafe { params(&h).count.unwrap()(h.plugin()) }, 9);
    let expected = [
        (1, "Rate", 0.0, 1.0, false),
        (2, "Sync", 0.0, 1.0, true),
        (3, "Synced rate", 0.0, 7.0, true),
        (4, "Shape", 0.0, 4.0, true),
        (5, "Depth", 0.0, 1.0, false),
        (6, "Phase", 0.0, 1.0, false),
        (7, "Retrigger", 0.0, 1.0, true),
        (8, "Polarity", 0.0, 1.0, true),
        (9, "Mode", 0.0, 1.0, true),
    ];
    for (index, (id, want_name, min, max, stepped)) in expected.iter().enumerate() {
        let i = info(&h, index as u32).expect("parameter info");
        assert_eq!(i.id, *id);
        assert_eq!(name(&i), *want_name);
        assert_eq!(i.min_value, *min);
        assert_eq!(i.max_value, *max);
        let flags = i.flags;
        assert_ne!(
            flags & oscairn_plugin::clap_sys::ext::params::CLAP_PARAM_IS_AUTOMATABLE,
            0
        );
        assert_eq!(
            flags & oscairn_plugin::clap_sys::ext::params::CLAP_PARAM_IS_STEPPED != 0,
            *stepped
        );
        assert_eq!(
            flags & oscairn_plugin::clap_sys::ext::params::CLAP_PARAM_IS_ENUM != 0,
            *stepped
        );
    }
    assert!(info(&h, 9).is_none());
    // Defaults: Rate is the knob position of 1 Hz; others as in plugins/lfo/lfo.cpp.
    assert_eq!(to_text(&h, 1, value(&h, 1)).as_deref(), Some("1.00 Hz"));
    assert_eq!(value(&h, 2), 0.0);
    assert_eq!(value(&h, 3), 4.0);
    assert_eq!(value(&h, 4), 0.0);
    assert_eq!(value(&h, 5), 1.0);
    assert_eq!(value(&h, 6), 0.0);
    assert_eq!(value(&h, 7), 0.0);
    assert_eq!(value(&h, 8), 0.0);
    assert_eq!(value(&h, 9), 0.0);
    // Value texts: labels, Hz, degrees and percent.
    assert_eq!(to_text(&h, 4, 0.0).as_deref(), Some("Sine"));
    assert_eq!(to_text(&h, 4, 4.0).as_deref(), Some("Sample and hold"));
    assert_eq!(to_text(&h, 3, 7.0).as_deref(), Some("1/32"));
    assert_eq!(to_text(&h, 1, 0.0).as_deref(), Some("0.01 Hz"));
    assert_eq!(to_text(&h, 1, 1.0).as_deref(), Some("1357 Hz"));
    assert_eq!(to_text(&h, 6, 0.5).as_deref(), Some("180°"));
    assert_eq!(to_text(&h, 5, 0.25).as_deref(), Some("25%"));
    assert!(to_text(&h, 1, f64::NAN).is_none());
    assert!(to_text(&h, 0, 0.0).is_none());
    assert!(to_text(&h, 10, 0.0).is_none());
    // Text back to values is case-sensitive for labels and clamps/validates numbers.
    assert_eq!(from_text(&h, 4, c"Sine"), Some(0.0));
    assert_eq!(from_text(&h, 4, c"Sample and hold"), Some(4.0));
    assert_eq!(from_text(&h, 4, c"sine"), None);
    assert_eq!(from_text(&h, 3, c"1/32"), Some(7.0));
    assert_eq!(from_text(&h, 6, c"50%"), Some(50.0 / 360.0));
    assert_eq!(from_text(&h, 5, c"25%"), Some(0.25));
    assert_eq!(
        from_text(&h, 1, c"1 Hz").map(f64::to_bits),
        Some(value(&h, 1).to_bits())
    );
    assert_eq!(from_text(&h, 1, c"0.001 Hz"), None);
    assert_eq!(from_text(&h, 1, c"2000 Hz"), None);
    assert_eq!(from_text(&h, 1, c"nan"), None);
    assert_eq!(from_text(&h, 0, c"Sine"), None);
    assert_eq!(from_text(&h, 10, c"Sine"), None);
}

#[test]
fn extensions_are_the_cpp_plugins() {
    let h = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    // SAFETY: the extension id and table types.
    let notes =
        unsafe { h.extension::<clap_plugin_note_ports>(CLAP_EXT_NOTE_PORTS.to_bytes_with_nul()) }
            .expect("note ports");
    // SAFETY: the live plugin's note-port count.
    assert_eq!(unsafe { notes.count.unwrap()(h.plugin(), true) }, 1);
    // SAFETY: as above.
    assert_eq!(unsafe { notes.count.unwrap()(h.plugin(), false) }, 0);
    // SAFETY: clap_note_port_info is plain old data, all zeros valid.
    let mut ni: oscairn_plugin::clap_sys::ext::note_ports::clap_note_port_info =
        unsafe { std::mem::zeroed() };
    // SAFETY: the live plugin and our info structure.
    assert!(unsafe { notes.get.unwrap()(h.plugin(), 0, true, &mut ni) });
    assert_eq!(
        ni.supported_dialects,
        CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI
    );
    assert_eq!(ni.preferred_dialect, CLAP_NOTE_DIALECT_CLAP);
    // SAFETY: NUL-terminated name.
    let ni_name = unsafe { CStr::from_ptr(ni.name.as_ptr()) };
    assert_eq!(ni_name.to_str().unwrap(), "Retrigger");
    // SAFETY: the live plugin and our info structure.
    assert!(!unsafe { notes.get.unwrap()(h.plugin(), 1, true, &mut ni) });

    // SAFETY: the extension id and table type.
    let lanes = unsafe {
        h.extension::<sys::oscairn_plugin_param_target_lanes>(
            sys::ids::OSCAIRN_EXT_PARAM_TARGET_LANES.to_bytes_with_nul(),
        )
    }
    .expect("lanes");
    // SAFETY: the live plugin's lane count.
    assert_eq!(unsafe { lanes.count.unwrap()(h.plugin()) }, 1);
    // SAFETY: oscairn_param_target_lane_info_t is plain old data, all zeros valid.
    let mut li: sys::oscairn_param_target_lane_info_t = unsafe { std::mem::zeroed() };
    // SAFETY: the live plugin and our info structure.
    assert!(unsafe { lanes.get.unwrap()(h.plugin(), 0, &mut li) });
    assert_eq!(li.lane, 0);
    // SAFETY: NUL-terminated name.
    let li_name = unsafe { CStr::from_ptr(li.name.as_ptr()) };
    assert_eq!(li_name.to_str().unwrap(), "LFO");
    // SAFETY: the live plugin and our info structure.
    assert!(!unsafe { lanes.get.unwrap()(h.plugin(), 1, &mut li) });

    // SAFETY: the extension id and table type.
    let ui = unsafe {
        h.extension::<sys::oscairn_plugin_ui>(sys::ids::OSCAIRN_EXT_UI.to_bytes_with_nul())
    }
    .expect("ui");
    assert!(
        ui.algorithm.is_none()
            && ui.seconds.is_none()
            && ui.tab_count.is_none()
            && ui.tab.is_none()
    );
    assert!(ui.param_tab.is_none() && ui.value_icon.is_none());
    for id in 1..=9u32 {
        // SAFETY: oscairn_param_hint_t is plain old data, all zeros valid.
        // SAFETY: oscairn_param_hint_t is plain old data, all zeros valid.
        let mut hint: sys::oscairn_param_hint_t = unsafe { std::mem::zeroed() };
        // SAFETY: the live plugin and our hint structure.
        assert!(unsafe { ui.param_hint.unwrap()(h.plugin(), id, &mut hint) });
        assert_eq!(hint.range_high, u32::MAX);
        assert_eq!(hint.role, 0);
        assert_eq!(hint.view, 0);
        assert_eq!(hint.field, 0);
        assert_eq!(hint.index, 0);
    }
    // SAFETY: oscairn_param_hint_t is plain old data, all zeros valid.
    let mut hint: sys::oscairn_param_hint_t = unsafe { std::mem::zeroed() };
    // SAFETY: the live plugin and our hint structure.
    assert!(!unsafe { ui.param_hint.unwrap()(h.plugin(), 0, &mut hint) });
    // SAFETY: the live plugin and our hint structure.
    assert!(!unsafe { ui.param_hint.unwrap()(h.plugin(), 10, &mut hint) });
}

#[test]
fn processing_leaves_audio_untouched_and_survives_hostile_values() {
    for rate in [44100.0, 48000.0, 96000.0] {
        let mut h = Harness::new(&clap_entry, ID, rate, 64).unwrap();
        let mut out = vec![vec![0.12345f32; 64]; 2];
        let before = out.clone();
        let mut events: Vec<Send> = vec![
            Send::Param {
                time: 0,
                id: 1,
                value: 0.75,
            },
            Send::Param {
                time: 0,
                id: 4,
                value: 2.0,
            },
            Send::Param {
                time: 1,
                id: 5,
                value: 1.0,
            },
            Send::Param {
                time: 2,
                id: 7,
                value: 1.0,
            },
            Send::Param {
                time: 2,
                id: 8,
                value: 1.0,
            },
            Send::Param {
                time: 2,
                id: 9,
                value: 1.0,
            },
            Send::NoteOn {
                time: 3,
                id: 1,
                key: 60,
                velocity: 0.8,
            },
            Send::NoteOff {
                time: 10,
                id: 1,
                key: 60,
            },
            Send::Midi {
                time: 12,
                data: [0x90, 61, 100],
            },
            Send::Midi {
                time: 13,
                data: [0x80, 61, 0],
            },
            Send::Param {
                time: 14,
                id: 1,
                value: f64::NAN,
            },
            Send::Param {
                time: 15,
                id: 1,
                value: f64::INFINITY,
            },
            Send::Param {
                time: 16,
                id: 1,
                value: -1e300,
            },
            Send::Param {
                time: 17,
                id: 1,
                value: 1e300,
            },
            Send::Param {
                time: 18,
                id: 2,
                value: -100.0,
            },
            Send::Param {
                time: 19,
                id: 3,
                value: 1e300,
            },
            Send::Param {
                time: 20,
                id: 4,
                value: f64::NEG_INFINITY,
            },
            Send::Param {
                time: 21,
                id: 0,
                value: 0.5,
            },
            Send::Param {
                time: 22,
                id: 100,
                value: 0.5,
            },
        ];
        events.push(Send::Param {
            time: 63,
            id: 6,
            value: 1.0,
        });
        // SAFETY: the live plugin, our buffers and events.
        let (status, _) = h.process(&mut [], &mut out, &events);
        assert_eq!(status, CLAP_PROCESS_CONTINUE);
        assert_eq!(
            out, before,
            "the LFO has no audio ports and must not write the host's buffers"
        );
        // Every block size, including 1 and an odd one, leaves the buffers alone too.
        for frames in [1usize, 17, 64] {
            let mut small = vec![vec![0.5f32; frames]; 2];
            let small_before = small.clone();
            let (status, _) = h.process(&mut [], &mut small, &[]);
            assert_eq!(status, CLAP_PROCESS_CONTINUE);
            assert_eq!(small, small_before);
        }
        // Reset leaves the parameters as they were and still processes.
        let p = h.plugin();
        // SAFETY: CLAP's reset, between blocks.
        unsafe { p.reset.unwrap()(p) };
        let mut out2 = vec![vec![0.0f32; 64]; 2];
        let (status, _) = h.process(&mut [], &mut out2, &[]);
        assert_eq!(status, CLAP_PROCESS_CONTINUE);
    }
}

#[test]
fn every_shape_polarity_mode_and_sync_division_runs() {
    for rate in [44100.0, 48000.0, 96000.0] {
        let mut h = OutputHost::new(&clap_entry, rate, 64);
        for shape in 0..=4u32 {
            for polarity in 0..=1u32 {
                for mode in 0..=1u32 {
                    for sync in 0..=1u32 {
                        for division in 0..=7u32 {
                            let mut events: Vec<RawEvent> = vec![
                                param(0, 1, 0.5),
                                param(0, 2, f64::from(sync)),
                                param(0, 3, f64::from(division)),
                                param(0, 4, f64::from(shape)),
                                param(0, 5, 0.5),
                                param(0, 6, 0.25),
                                param(0, 7, 1.0),
                                param(0, 8, f64::from(polarity)),
                                param(0, 9, f64::from(mode)),
                                note_on(5, 1, 60, 1.0),
                                note_off(20, 1, 60),
                                midi(21, [0x90, 61, 100]),
                            ];
                            events.push(param(30, 1, 0.25));
                            let tr = transport(true, 137.0, 3 * 960 * 48000);
                            let n = h.process(64, &events, Some(&tr));
                            assert!(n > 0, "shape {shape} polarity {polarity} mode {mode} sync {sync} division {division}");
                            let out = h.last_events();
                            assert_eq!(out.len(), n);
                            for e in &out {
                                assert!(e.time < 64);
                                assert_eq!(e.type_, sys::OSCAIRN_EVENT_PARAM_TARGET as u16);
                                assert_eq!(e.space_id, SPACE);
                                assert_eq!(e.lane, 0);
                                assert_eq!(e.note_id, -1);
                                assert_eq!(e.port_index, -1);
                                assert_eq!(e.channel, -1);
                                assert_eq!(e.key, -1);
                                assert_eq!(
                                    e.mode,
                                    if mode != 0 {
                                        sys::oscairn_param_target_mode::OSCAIRN_PARAM_TARGET_SET
                                    } else {
                                        sys::oscairn_param_target_mode::OSCAIRN_PARAM_TARGET_MODULATE
                                    }
                                );
                                assert!(e.value.is_finite());
                                if polarity != 0 {
                                    assert!(e.value >= 0.0 && e.value <= 0.5);
                                } else if mode == 0 {
                                    assert!(e.value >= -0.5 && e.value <= 0.5);
                                } else {
                                    assert!(e.value >= 0.25 && e.value <= 0.75);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn state_is_only_the_parameter_values() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    // plugins/lfo/lfo.cpp offers no clap.state extension.
    assert!(h.save().is_none());
    assert!(!h.load(&[]));
    assert!(!h.load(&[0u8; 4096]));
    // Setting parameters through a block is reflected by get_value.
    let mut out = vec![vec![0.0f32; 64]; 2];
    h.process(
        &mut [],
        &mut out,
        &[
            Send::Param {
                time: 0,
                id: 1,
                value: 0.5,
            },
            Send::Param {
                time: 0,
                id: 5,
                value: 0.25,
            },
        ],
    );
    assert_eq!(value(&h, 1), 0.5);
    assert_eq!(value(&h, 5), 0.25);
}

#[test]
fn rates_past_768_khz_are_refused() {
    assert!(Harness::new(&clap_entry, ID, 768_000.0, 64).is_ok());
    for rate in [768_001.0, 1e12, f64::INFINITY] {
        assert!(Harness::new(&clap_entry, ID, rate, 64).is_err(), "{rate}");
    }
}

#[test]
fn a_tempo_past_1000_bpm_is_taken_as_none() {
    // Synced: a tempo out of range runs at the default 120 BPM, as no tempo does.
    let values = |tempo: f64| {
        let mut h = OutputHost::new(&clap_entry, 48000.0, 64);
        let tr = transport(true, tempo, 0);
        (0..8)
            .flat_map(|_| {
                h.process(64, &[param(0, 2, 1.0), param(0, 3, 7.0)], Some(&tr));
                h.last_events().into_iter().map(|e| e.value.to_bits())
            })
            .collect::<Vec<_>>()
    };
    assert!(!values(120.0).is_empty());
    assert_eq!(values(5000.0), values(120.0));
    assert_ne!(values(1000.0), values(120.0));
}
