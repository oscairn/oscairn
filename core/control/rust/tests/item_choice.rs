// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn.item-choice/draft-1 (RFC 0052) as core/engine/tests/item_choice.cpp drove it on the plugin itself, in this process and in a
//! worker: set_item and get_item while another thread processes, two pickers of one type, the mode filter acting from the block that changes
//! the mode, refusals that leave the state and the audio unchanged with their messages, and NULL restoring the built-in model.
//! The C++ test's guard against allocation on the audio thread is not ported here. Its own test binary: the placement policy is the process's.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use clap_sys::events::{clap_event_header, clap_event_note, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_ON};
use common::{fixtures, param_event, place, ClapEvent, Direct, Res};
use oscairn_clap_sys::oscairn_item_t;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::time::{Duration, Instant};

const FRAMES: usize = 64;
const MODEL: &str = "org.kick.test.model";

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-6
}
fn item(kind: &str, id: &str, name: &str, sha: char, path: &std::path::Path, version: u32) -> oscairn_item_t {
    let mut i = oscairn_item_t::default();
    let fields = [kind.to_owned(), id.to_owned(), name.to_owned(), sha.to_string().repeat(64), path.to_string_lossy().into_owned()];
    for (slot, f) in [&mut i.type_[..], &mut i.id, &mut i.name, &mut i.sha256, &mut i.path].into_iter().zip(fields) {
        slot.iter_mut().zip(f.bytes()).for_each(|(c, b)| *c = b as std::ffi::c_char);
    }
    i.version = version;
    i
}
fn model(dir: &std::path::Path, name: &str, text: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}
fn note_on() -> ClapEvent {
    let header = clap_event_header { size: size_of::<clap_event_note>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_NOTE_ON, flags: 0 };
    ClapEvent::from(&clap_event_note { header, note_id: 1, port_index: 0, channel: 0, key: 60, velocity: 1.0 })
}
/// One block: its first sample on both channels.
fn render(p: &Direct, events: &[ClapEvent]) -> Res<(f32, f32)> {
    let mut out = vec![vec![0.0; FRAMES]; 2];
    p.process_audio(FRAMES as u32, &[], &mut out, events, None)?;
    Ok((out[0][0], out[1][0]))
}
fn refused(p: &Direct, picker: &str, kind: &str, item: Option<&oscairn_item_t>, message: &str, label: &str) {
    let failure = p.0.set_item(picker, kind, item).expect_err(label);
    assert!(failure.message.contains(message), "{label}: expected '{message}', got '{}'", failure.message);
}
fn wait(mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    done()
}

fn exercise(label: &str, fixture: &str, dir: &std::path::Path) -> Res {
    let (a, b, c, bad) = (
        model(dir, "model_a.json", r#"{"scale": 0.5}"#),
        model(dir, "model_b.json", r#"{"scale": 1.5, "fits": [2]}"#),
        model(dir, "model_c.json", r#"{"scale": 0.25}"#),
        model(dir, "bad.json", "{not valid}"),
    );
    let (item_a, item_b, item_c) = (item(MODEL, "id-a", "Model A", 'a', &a, 1), item(MODEL, "id-b", "Model B", 'b', &b, 1), item(MODEL, "id-c", "Model C", 'c', &c, 1));
    let (item_v2, item_bad) = (item(MODEL, "id-v2", "Model V2", 'd', &a, 2), item(MODEL, "id-bad", "Bad Model", 'e', &bad, 1));
    let host = Direct::load(fixture, "org.kick.test.stepped", 44100.0, FRAMES as u32)?;
    let synth = Direct::load(fixture, "org.kick.test.synth", 44100.0, FRAMES as u32)?;
    let p = &host;

    // A plugin without the extension has no choice to make.
    assert!(!synth.0.has_item_choice(), "{label}: synth has no item choice");
    assert!(synth.0.get_item("primary").map_err(|f| f.message)?.is_none(), "{label}: synth get_item is empty");
    refused(&synth, "primary", MODEL, None, "does not support item choice", &format!("{label}: synth set_item"));

    // One with it starts at the built-in model for both pickers.
    assert!(p.0.has_item_choice(), "{label}: stepped has item choice");
    for picker in ["primary", "filtered", "unknown"] {
        assert!(p.0.get_item(picker).map_err(|f| f.message)?.is_none(), "{label}: {picker} starts built-in");
    }
    assert!(render(p, &[note_on()]).is_ok_and(|(l, r)| near(l, 0.5) && near(r, 0.5)), "{label}: initial built-in output");

    // Another thread processes while this one sets and gets.
    let (stop, blocks) = (AtomicBool::new(false), AtomicU32::new(0));
    let (left, right) = (AtomicU32::new(0), AtomicU32::new(0));
    let last = |a: &AtomicU32| f32::from_bits(a.load(Acquire));
    let until_left = |target: f32| {
        let before = blocks.load(Acquire);
        wait(|| {
            p.0.service();
            blocks.load(Acquire) > before + 2 && near(last(&left), target)
        })
    };
    let result = std::thread::scope(|scope| -> Res {
        let audio = scope.spawn(|| -> Res {
            let mut out = vec![vec![0.0; FRAMES]; 2];
            while !stop.load(Acquire) {
                p.process_audio(FRAMES as u32, &[], &mut out, &[], None)?;
                left.store(out[0][FRAMES - 1].to_bits(), Release);
                right.store(out[1][FRAMES - 1].to_bits(), Release);
                blocks.fetch_add(1, Release);
                std::thread::sleep(Duration::from_micros(200));
            }
            Ok(())
        });
        let run = || -> Res {
            assert!(wait(|| blocks.load(Acquire) >= 2), "{label}: audio thread started");
            p.0.set_item("primary", MODEL, Some(&item_a)).map_err(|f| f.message)?;
            let got = p.0.get_item("primary").map_err(|f| f.message)?;
            assert!(got.as_ref().is_some_and(|(id, sha)| id == "id-a" && *sha == "a".repeat(64)), "{label}: get_item primary after set: {got:?}");
            assert!(p.0.get_item("filtered").map_err(|f| f.message)?.is_none(), "{label}: filtered still built-in");
            assert!(until_left(0.25), "{label}: primary plays the new model while processing: {}", last(&left));
            assert!(near(last(&right), 0.5), "{label}: filtered stays built-in while primary changes");
            // Again while processing, to exercise the retirement mailbox and reclamation.
            p.0.set_item("primary", MODEL, Some(&item_c)).map_err(|f| f.message)?;
            assert!(until_left(0.125), "{label}: primary plays the second model: {}", last(&left));
            p.0.set_item("primary", MODEL, Some(&item_a)).map_err(|f| f.message)?;
            assert!(until_left(0.25), "{label}: primary back to 0.25: {}", last(&left));
            Ok(())
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)); // the audio thread is stopped whatever happens
        stop.store(true, Release);
        let outcome = outcome.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        audio.join().map_err(|_| "the audio thread panicked")??;
        outcome
    });
    result?;
    p.0.service();

    // The mode-filtered picker: the mode is 0, model B fits 2 only: refused, nothing changes.
    refused(p, "filtered", MODEL, Some(&item_b), "does not fit the current mode", &format!("{label}: mode mismatch"));
    assert!(p.0.get_item("filtered").map_err(|f| f.message)?.is_none(), "{label}: filtered unchanged after the refusal");
    assert!(render(p, &[]).is_ok_and(|(l, r)| near(l, 0.25) && near(r, 0.5)), "{label}: output unchanged after the refusal");
    // Mode 2, then model B on "filtered".
    render(p, &[param_event(9, 2.0, 0)])?;
    p.0.service();
    p.0.set_item("filtered", MODEL, Some(&item_b)).map_err(|f| f.message)?;
    let got = p.0.get_item("filtered").map_err(|f| f.message)?;
    assert!(got.as_ref().is_some_and(|(id, sha)| id == "id-b" && *sha == "b".repeat(64)), "{label}: get_item filtered in mode 2: {got:?}");
    assert!(render(p, &[]).is_ok_and(|(l, r)| near(l, 0.25) && near(r, 0.75)), "{label}: filtered plays 0.75 in mode 2");
    // Mode 3 in this block: the built-in plays from that block on; back to 2: model B again from that block.
    assert!(render(p, &[param_event(9, 3.0, 0)]).is_ok_and(|(l, r)| near(l, 0.25) && near(r, 0.5)), "{label}: filtered falls back to built-in in mode 3 from that block on");
    assert!(render(p, &[param_event(9, 2.0, 0)]).is_ok_and(|(l, r)| near(l, 0.25) && near(r, 0.75)), "{label}: filtered resumes model B when the mode returns to 2");

    // Refusals change nothing.
    refused(p, "nope", MODEL, Some(&item_a), "Unknown picker", &format!("{label}: unknown picker"));
    refused(p, "primary", "org.kick.test.other", Some(&item_a), "Unsupported item type", &format!("{label}: wrong type"));
    refused(p, "primary", MODEL, Some(&item_v2), "Unsupported model version", &format!("{label}: version above max"));
    refused(p, "primary", MODEL, Some(&item_bad), "Malformed model document", &format!("{label}: malformed document"));
    assert!(p.0.get_item("primary").map_err(|f| f.message)?.is_some_and(|(id, _)| id == "id-a"), "{label}: primary intact after refusals");
    assert!(p.0.get_item("filtered").map_err(|f| f.message)?.is_some_and(|(id, _)| id == "id-b"), "{label}: filtered intact after refusals");
    assert!(render(p, &[]).is_ok_and(|(l, r)| near(l, 0.25) && near(r, 0.75)), "{label}: audio intact after refusals");
    // Hostile pickers.
    refused(p, "", MODEL, None, "Invalid", &format!("{label}: empty picker"));
    refused(p, &"a".repeat(200), MODEL, None, "Invalid", &format!("{label}: oversized picker"));
    // NULL is the built-in model, never refused.
    p.0.set_item("primary", MODEL, None).map_err(|f| f.message)?;
    p.0.set_item("filtered", MODEL, None).map_err(|f| f.message)?;
    assert!(p.0.get_item("primary").map_err(|f| f.message)?.is_none() && p.0.get_item("filtered").map_err(|f| f.message)?.is_none(), "{label}: built-in after NULL");
    render(p, &[])?;
    p.0.service();
    assert!(render(p, &[]).is_ok_and(|(l, r)| near(l, 0.5) && near(r, 0.5)), "{label}: both channels play built-in after NULL");
    Ok(())
}

#[test]
fn an_item_is_chosen_while_processing_filtered_by_mode_refused_without_change_and_restored_by_null() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let dir = std::env::temp_dir().join(format!("oscairn-item-choice-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut result = Ok(());
    for (label, worker, hosts) in common::placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        result = result.and_then(|()| exercise(label, &fixture, &dir));
    }
    std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    result
}
