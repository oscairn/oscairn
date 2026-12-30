// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for RFC 0049 step 4.7 (capture buffer, take discovery, rename/delete,
//! storage, export job lifecycle, `record.start`/`record.stop`/`record.play`, and the `record`
//! subscription topic).

#![allow(clippy::indexing_slicing)] // the tests index what they have just checked the size of
mod common;
use common::{fixtures, forbid_allocation, session, Home, Res, Rig};
use oscairn_control::session::{ChainPlace, PartInput, RecordFrom, RecordTap, RecordUntil, RecordWhen, Take, TapKind};
use oscairn_control::{JsonRpc, Session};
use oscairn_engine_core::graph::Port;
use oscairn_engine_core::recorder::NOTE_CAPACITY;
use oscairn_engine_core::Event;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The data folder and OSCAIRN_TIME are the process's: one test at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn call(rpc: &mut JsonRpc, session: &mut Session, method: &str, params: &str) -> String {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    rpc.dispatch(session, req.as_bytes()).unwrap_or_default()
}

fn write_take(dir: &Path, state: &str, files: &[(&str, &[u8])]) {
    assert!(fs::create_dir_all(dir).is_ok());
    let mut entries = Vec::new();
    for (name, body) in files {
        assert!(fs::write(dir.join(name), body).is_ok());
        entries.push(format!(r#"{{"file":"{name}"}}"#));
    }
    let json = format!(
        r#"{{"format":"oscairn.take","state":"{state}","error":"","sampleRate":48000,"start":1024,"frames":4800,"droppedNotes":2,"files":[{}],"overruns":[[10,20]]}}"#,
        entries.join(",")
    );
    assert!(fs::write(dir.join("take.json"), json).is_ok());
}

#[test]
#[allow(clippy::panic)]
fn recording_slice_one_end_to_end() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!("oscairn-rust-recording-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let data = root.join("data");
    let export_into = root.join("usb");
    assert!(fs::create_dir_all(&data).is_ok());
    assert!(fs::create_dir_all(&export_into).is_ok());
    std::env::set_var("OSCAIRN_DATA_HOME", &data);

    // Pre-populate recordings on disk: one closed, one unclosed (normalized to failed / not closed),
    // one bogus directory without a valid format, and one stamped + one numbered take.
    let recs = data.join("recordings");
    write_take(&recs.join("2026-12-17 08-00-00 First"), "done", &[("Main.wav", &[1, 2, 3, 4])]);
    write_take(&recs.join("Take 0007 Second"), "recording", &[("Main.wav", &[5, 6])]);
    assert!(fs::create_dir_all(recs.join("not-a-take")).is_ok());
    assert!(fs::write(recs.join("not-a-take/take.json"), r#"{"format":"other"}"#).is_ok());

    let Ok(mut session) = Session::new(48_000.0, 256) else {
        panic!("session init failed");
    };
    let mut rpc = JsonRpc::new();

    // Capture buffer defaults & persistence (a missing file keeps the default 30 seconds).
    let got = call(&mut rpc, &mut session, "capture.buffer", "{}");
    assert!(got.contains(r#""seconds":30,"default":30,"max":120"#), "{got}");
    assert!(got.contains(r#"{"seconds":0,"memory":0}"#), "{got}");
    // 10s @ 48kHz, stereo, max_frames=256: 2 * (480000 + 256) * 4 + 65536 * 16 = 3842048 + 1048576 = 4890624
    assert!(got.contains(r#"{"seconds":10,"memory":4890624}"#), "{got}");
    assert!(got.contains(r#""10":4890624"#), "{got}");

    let set = call(&mut rpc, &mut session, "capture.buffer", r#"{"seconds":60}"#);
    assert!(set.contains(r#""accepted":true,"seconds":60"#), "{set}");
    assert_eq!(fs::read_to_string(data.join("capture-buffer")).ok().as_deref(), Some("60\n"));

    // Persisted value survives a fresh Session.
    let Ok(mut session2) = Session::new(48_000.0, 256) else {
        panic!("session2 init failed");
    };
    let mut rpc2 = JsonRpc::new();
    let got2 = call(&mut rpc2, &mut session2, "capture.buffer", "{}");
    assert!(got2.contains(r#""seconds":60,"default":30,"max":120"#), "{got2}");

    // Policy clamps choices and error message.
    let pol = call(&mut rpc, &mut session, "capture.policy", r#"{"default":15,"max":30}"#);
    assert!(pol.contains(r#""accepted":true"#), "{pol}");
    let past = call(&mut rpc, &mut session, "capture.buffer", r#"{"seconds":60}"#);
    assert!(past.contains(r#""code":-32602"#), "{past}");
    assert!(past.contains("up to 30 on this device"), "{past}");
    assert!(past.contains(r#""reason":"invalid""#), "{past}");

    // record.takes discovers valid takes sorted by folder name, normalizing unclosed state.
    let takes = call(&mut rpc, &mut session, "record.takes", "{}");
    let first_pos = takes.find("2026-12-17 08-00-00 First");
    let second_pos = takes.find("Take 0007 Second");
    assert!(first_pos.is_some() && second_pos.is_some() && first_pos < second_pos, "{takes}");
    assert!(!takes.contains("not-a-take"), "{takes}");
    assert!(takes.contains(r#""state":"failed""#), "{takes}");
    assert!(takes.contains(r#""error":"not closed""#), "{takes}");
    assert!(takes.contains(r#""bytes":4"#), "{takes}");
    assert!(takes.contains(r#""overruns":[{"start":10,"frames":20}]"#), "{takes}");

    // record.rename preserves timestamp and take-number prefixes and sanitizes FAT-disallowed chars.
    let first_id = session.record_takes().into_iter().find(|t| t.folder.ends_with("First")).map(|t| t.take);
    let second_id = session.record_takes().into_iter().find(|t| t.folder.ends_with("Second")).map(|t| t.take);
    let (Some(first_id), Some(second_id)) = (first_id, second_id) else {
        panic!("expected both discovered takes");
    };

    let bad_name = call(&mut rpc, &mut session, "record.rename", &format!(r#"{{"take":{first_id},"name":"  ..."}}"#));
    assert!(bad_name.contains(r#""code":-32602"#) && bad_name.contains("a take's name cannot be empty"), "{bad_name}");

    let ren1 = call(&mut rpc, &mut session, "record.rename", &format!(r#"{{"take":{first_id},"name":"  My/Idea:1. "}}"#));
    assert!(ren1.contains(r#""accepted":true"#), "{ren1}");
    assert!(recs.join("2026-12-17 08-00-00 My_Idea_1").is_dir());

    let ren2 = call(&mut rpc, &mut session, "record.rename", &format!(r#"{{"take":{second_id},"name":"Chorus"}}"#));
    assert!(ren2.contains(r#""accepted":true"#), "{ren2}");
    assert!(recs.join("Take 0007 Chorus").is_dir());

    // record.storage reports non-zero capacity.
    let storage = call(&mut rpc, &mut session, "record.storage", "{}");
    assert!(storage.contains(r#""free":"#) && storage.contains(r#""capacity":"#), "{storage}");
    assert!(!storage.contains(r#""capacity":0"#), "{storage}");

    // record.export copies atomically into destination and refuses duplicate destination or missing take.
    let bad_exp = call(&mut rpc, &mut session, "record.export", &format!(r#"{{"take":999,"folder":{}}}"#, oscairn_control::json::quote(&export_into.to_string_lossy())));
    assert!(bad_exp.contains(r#""code":-32602"#) && bad_exp.contains("no such take"), "{bad_exp}");

    let rel_exp = call(&mut rpc, &mut session, "record.export", &format!(r#"{{"take":{first_id},"folder":"relative"}}"#));
    assert!(rel_exp.contains(r#""code":-32602"#) && rel_exp.contains("folder is not a folder that is there"), "{rel_exp}");

    let exp = call(&mut rpc, &mut session, "record.export", &format!(r#"{{"take":{first_id},"folder":{}}}"#, oscairn_control::json::quote(&export_into.to_string_lossy())));
    // The job numbers count across the tests of this binary: whatever number it is given.
    let job = exp.split(r#""job":"#).nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).unwrap_or_default().to_owned();
    assert!(!job.is_empty(), "{exp}");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut done = false;
    while Instant::now() < deadline {
        let status = call(&mut rpc, &mut session, "record.exportJob", &format!(r#"{{"job":{job}}}"#));
        if status.contains(r#""state":"done""#) {
            done = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(done, "export job did not finish in time");
    assert!(export_into.join("2026-12-17 08-00-00 My_Idea_1/Main.wav").is_file());

    // record.delete removes the take and refuses a second delete.
    let del = call(&mut rpc, &mut session, "record.delete", &format!(r#"{{"take":{second_id}}}"#));
    assert!(del.contains(r#""accepted":true"#), "{del}");
    assert!(!recs.join("Take 0007 Chorus").exists());
    let del_again = call(&mut rpc, &mut session, "record.delete", &format!(r#"{{"take":{second_id}}}"#));
    assert!(del_again.contains(r#""code":-32602"#) && del_again.contains("no such take"), "{del_again}");

    // Symlink escape in recordings/ is refused by record.delete.
    #[cfg(unix)]
    {
        let outside = root.join("outside-take");
        write_take(&outside, "done", &[]);
        let link = recs.join("2026-12-17 09-00-00 Escaped");
        assert!(std::os::unix::fs::symlink(&outside, &link).is_ok());
        let escaped_id = session.record_takes().into_iter().find(|t| t.folder.ends_with("Escaped")).map(|t| t.take);
        assert!(escaped_id.is_some());
        if let Some(id) = escaped_id {
            let refused = call(&mut rpc, &mut session, "record.delete", &format!(r#"{{"take":{id}}}"#));
            assert!(refused.contains(r#""code":-32602"#) && refused.contains("that take is not in the recordings folder"), "{refused}");
        }
        assert!(outside.is_dir(), "outside directory must remain untouched");
    }

    // Subscribing to `record` succeeds (and emits nothing when no take is live).
    let sub = call(&mut rpc, &mut session, "subscribe", r#"{"topics":["record"]}"#);
    assert!(sub.contains(r#""accepted":true"#), "{sub}");
    assert!(rpc.notifications(&mut session, 100_000_000).is_empty());

    // record.start validation and live recording lifecycle (slice 2).
    let bad_from = call(&mut rpc, &mut session, "record.start", r#"{"from":"yesterday"}"#);
    assert!(bad_from.contains(r#""code":-32602"#), "{bad_from}");
    let bad_until = call(&mut rpc, &mut session, "record.start", r#"{"until":{"seconds":0}}"#);
    assert!(bad_until.contains(r#""code":-32602"#) && bad_until.contains("more than 0"), "{bad_until}");
    let bad_ago = call(&mut rpc, &mut session, "record.start", r#"{"from":{"secondsAgo":5000}}"#);
    assert!(bad_ago.contains(r#""code":-32602"#) && bad_ago.contains("secondsAgo is 0 to 3600"), "{bad_ago}");

    // secondsAgo when capture buffer is off returns -32007 with reason "off".
    assert!(call(&mut rpc, &mut session, "record.retro", r#"{"seconds":0}"#).contains(r#""accepted":true"#));
    let off = call(&mut rpc, &mut session, "record.start", r#"{"from":{"secondsAgo":1}}"#);
    assert!(off.contains(r#""code":-32007"#) && off.contains(r#""reason":"off""#), "{off}");

    // record.play(0) is accepted when idle; unknown take is -32602.
    assert!(call(&mut rpc, &mut session, "record.play", r#"{"take":0}"#).contains(r#""accepted":true"#));
    let no_play = call(&mut rpc, &mut session, "record.play", r#"{"take":999}"#);
    assert!(no_play.contains(r#""code":-32602"#) && no_play.contains("no such take"), "{no_play}");

    // Start a live take, render blocks, refuse a second concurrent open take, then stop and wait.
    let Some(mut audio) = session.take_audio() else {
        panic!("expected SessionAudio");
    };
    let started = call(&mut rpc, &mut session, "record.start", r#"{"name":"Live"}"#);
    assert!(started.contains(r#""take":1"#), "{started}");
    let busy = call(&mut rpc, &mut session, "record.start", r#"{"name":"Second"}"#);
    assert!(busy.contains(r#""code":-32007"#) && busy.contains(r#""reason":"busy""#), "{busy}");

    for _ in 0..4 {
        let mut left = [0.0_f32; 256];
        let mut right = [0.0_f32; 256];
        assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256));
    }
    assert!(call(&mut rpc, &mut session, "record.stop", r#"{"take":1}"#).contains(r#""accepted":true"#));

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut take_done = false;
    while Instant::now() < deadline {
        assert!(session.service().is_ok());
        if let Some(t) = session.record_takes().into_iter().find(|t| t.take == 1) {
            if t.state == "done" {
                assert_eq!(t.frames, 1024);
                assert!(t.files.iter().any(|f| f == "Main.wav"), "{:?}", t.files);
                assert!(t.files.iter().any(|f| f == "Notes.mid"), "{:?}", t.files);
                take_done = true;
                break;
            }
            assert_ne!(t.state, "failed", "take failed: {}", t.error);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(take_done, "live take did not finish in time");

    // Play back the finished take and verify playing flag, then stop.
    assert!(call(&mut rpc, &mut session, "record.play", r#"{"take":1}"#).contains(r#""accepted":true"#));
    let playing_takes = call(&mut rpc, &mut session, "record.takes", "{}");
    assert!(playing_takes.contains(r#""take":1"#) && playing_takes.contains(r#""playing":true"#), "{playing_takes}");
    assert!(call(&mut rpc, &mut session, "record.play", r#"{"take":0}"#).contains(r#""accepted":true"#));

    // Notes-only take cannot be played back.
    let notes_only = call(&mut rpc, &mut session, "record.start", r#"{"name":"Midi","taps":[{"kind":"notes"}]}"#);
    assert!(notes_only.contains(r#""take":2"#), "{notes_only}");
    let mut left = [0.0_f32; 256];
    let mut right = [0.0_f32; 256];
    assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256));
    assert!(call(&mut rpc, &mut session, "record.stop", r#"{"take":2}"#).contains(r#""accepted":true"#));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut notes_done = false;
    while Instant::now() < deadline {
        assert!(session.service().is_ok());
        if session.record_takes().into_iter().any(|t| t.take == 2 && t.state == "done") {
            notes_done = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(notes_done, "notes-only take did not finish in time");
    let no_audio = call(&mut rpc, &mut session, "record.play", r#"{"take":2}"#);
    assert!(no_audio.contains(r#""code":-32602"#) && no_audio.contains("that take has no audio to play"), "{no_audio}");

    std::env::remove_var("OSCAIRN_DATA_HOME");
    let _ = fs::remove_dir_all(&root);
}

/// A 32-bit float stereo WAV of `frames` (a left that counts up and a right that counts down), and what it holds.
fn write_wav(path: &Path, frames: usize) -> Vec<f32> {
    let samples: Vec<f32> = (0..frames).flat_map(|i| [(i + 1) as f32 / 2048.0, -((i + 1) as f32) / 4096.0]).collect();
    let data: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + data.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([3, 0, 2, 0]); // IEEE float, two channels
    wav.extend(48_000_u32.to_le_bytes());
    wav.extend((48_000_u32 * 8).to_le_bytes());
    wav.extend([8, 0, 32, 0]);
    wav.extend(b"data");
    wav.extend((data.len() as u32).to_le_bytes());
    wav.extend(data);
    assert!(fs::write(path, wav).is_ok());
    samples
}

/// A take of an earlier run plays back into the outputs only when asked, offline, and is renamed and deleted (recording.cpp).
#[test]
#[allow(clippy::panic)]
fn an_earlier_take_plays_back_and_is_renamed_and_deleted() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!("oscairn-rust-recording-play-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let recs = root.join("data").join("recordings");
    std::env::set_var("OSCAIRN_DATA_HOME", root.join("data"));
    let lick = recs.join("2026-12-17 08-00-00 Lick");
    write_take(&lick, "done", &[]);
    let samples = write_wav(&lick.join("Main.wav"), 1000);
    assert!(fs::write(lick.join("take.json"), r#"{"format":"oscairn.take","state":"done","error":"","sampleRate":48000,"start":0,"frames":1000,"droppedNotes":0,"files":[{"file":"Main.wav"}],"overruns":[]}"#).is_ok());
    let Ok(mut session) = Session::new(48_000.0, 128) else { panic!("session init failed") };
    let mut rpc = JsonRpc::new();
    let Some(mut audio) = session.take_audio() else { panic!("expected SessionAudio") };
    let take = session.record_takes().into_iter().find(|t| t.folder.ends_with(" Lick")).map_or(0, |t| t.take);
    assert!(take > 0, "the take of an earlier run is found");
    let mut render = |session: &mut Session, out: &mut Vec<f32>| {
        assert!(session.service().is_ok());
        let (mut l, mut r) = ([0.0_f32; 128], [0.0_f32; 128]);
        assert!(audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], 128));
        out.extend(l.iter().zip(&r).flat_map(|(l, r)| [*l, *r]));
    };
    let find = |session: &mut Session| session.record_takes().into_iter().find(|t| t.take == take);
    let mut out = Vec::new();
    render(&mut session, &mut out);
    assert!(out.iter().all(|v| *v == 0.0) && find(&mut session).is_some_and(|t| !t.playing), "nothing plays until asked");
    assert!(call(&mut rpc, &mut session, "record.play", &format!(r#"{{"take":{take}}}"#)).contains(r#""accepted":true"#));
    out.clear();
    while out.len() < samples.len() + 512 * 2 {
        render(&mut session, &mut out);
    }
    assert!(session.service().is_ok());
    let (played, after) = out.split_at(samples.len());
    assert!(played == samples, "played back, the outputs are the take's samples");
    assert!(after.iter().all(|v| *v == 0.0), "and silence once it ends");
    assert!(find(&mut session).is_some_and(|t| !t.playing), "it is no longer playing once it ended");
    call(&mut rpc, &mut session, "record.play", &format!(r#"{{"take":{take}}}"#));
    render(&mut session, &mut out);
    assert!(find(&mut session).is_some_and(|t| t.playing), "playing while it plays");
    call(&mut rpc, &mut session, "record.play", r#"{"take":0}"#);
    assert!(session.service().is_ok());
    assert!(find(&mut session).is_some_and(|t| !t.playing), "and stopped when asked");

    assert!(call(&mut rpc, &mut session, "record.rename", &format!(r#"{{"take":{take},"name":"Best lick"}}"#)).contains(r#""accepted":true"#));
    let renamed = find(&mut session).map(|t| t.folder).unwrap_or_default();
    let name = Path::new(&renamed).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    assert!(name.ends_with(" Best lick") && name.len() == 19 + 1 + 9 && Path::new(&renamed).exists(), "renamed, its folder keeps its time and takes the name: {renamed}");
    let empty = call(&mut rpc, &mut session, "record.rename", &format!(r#"{{"take":{take},"name":"  "}}"#));
    assert!(empty.contains(r#""code":-32602"#) && Path::new(&renamed).exists(), "an empty name is refused: {empty}");
    assert!(call(&mut rpc, &mut session, "record.delete", &format!(r#"{{"take":{take}}}"#)).contains(r#""accepted":true"#));
    assert!(find(&mut session).is_none() && !Path::new(&renamed).exists(), "deleted, its folder goes");
    assert!(call(&mut rpc, &mut session, "record.delete", &format!(r#"{{"take":{take}}}"#)).contains(r#""code":-32602"#), "a take deleted is no longer found");
    std::env::remove_var("OSCAIRN_DATA_HOME");
    let _ = fs::remove_dir_all(&root);
}

/// RFC 0035: with the time unknown, a take's folder is named by a take number the device never gives twice, not by the clock;
/// with it known, by the clock as before.
#[test]
#[allow(clippy::panic)]
fn takes_are_named_by_number_when_the_time_is_unknown() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!("oscairn-rust-recording-names-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    std::env::set_var("OSCAIRN_DATA_HOME", root.join("data"));
    std::env::set_var("OSCAIRN_TIME", "unknown");
    let folder_of = |session: &mut Session, take: u32| session.record_takes().into_iter().find(|t| t.take == take).map(|t| Path::new(&t.folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    // A take of `name`, stopped after a block and waited for; its folder's name.
    let take = |session: &mut Session, rpc: &mut JsonRpc, audio: &mut oscairn_control::session::SessionAudio, name: &str| -> String {
        let started = call(rpc, session, "record.start", &format!(r#"{{"name":"{name}"}}"#));
        let id: u32 = started.split("\"take\":").nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{started}"));
        let (mut l, mut r) = ([0.0_f32; 128], [0.0_f32; 128]);
        assert!(audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], 128));
        assert!(call(rpc, session, "record.stop", &format!(r#"{{"take":{id}}}"#)).contains(r#""accepted":true"#));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !session.record_takes().iter().any(|t| t.take == id && t.state == "done") {
            assert!(session.service().is_ok());
            std::thread::sleep(Duration::from_millis(5));
        }
        folder_of(session, id).unwrap_or_default()
    };
    let Ok(mut session) = Session::new(48_000.0, 128) else { panic!("session init failed") };
    let mut rpc = JsonRpc::new();
    let Some(mut audio) = session.take_audio() else { panic!("expected SessionAudio") };
    let first = take(&mut session, &mut rpc, &mut audio, "Song");
    assert_eq!(first, "Take 0001 Song", "the first take with the time unknown is take 1");
    assert!(fs::create_dir_all(root.join("data/recordings/Take 0002 Song")).is_ok()); // one copied in
    let second = take(&mut session, &mut rpc, &mut audio, "Song");
    assert_eq!(second, "Take 0002 Song 2", "the next is take 2, beside the folder already there");
    let id = session.record_takes().into_iter().find(|t| t.folder.ends_with("Take 0001 Song")).map_or(0, |t| t.take);
    assert!(call(&mut rpc, &mut session, "record.rename", &format!(r#"{{"take":{id},"name":"Best"}}"#)).contains(r#""accepted":true"#));
    assert!(session.record_takes().iter().any(|t| t.folder.ends_with("Take 0001 Best")), "renamed, it keeps its take number");
    let Ok(mut again) = Session::new(48_000.0, 128) else { panic!("session init failed") };
    let Some(mut again_audio) = again.take_audio() else { panic!("expected SessionAudio") };
    let mut again_rpc = JsonRpc::new();
    assert_eq!(take(&mut again, &mut again_rpc, &mut again_audio, "Song"), "Take 0003 Song", "a restarted engine goes on counting");
    std::env::set_var("OSCAIRN_TIME", "known");
    let dated = take(&mut again, &mut again_rpc, &mut again_audio, "Dated");
    assert!(dated.len() == 19 + 6 && dated.as_bytes().get(4) == Some(&b'-') && dated.as_bytes().get(10) == Some(&b' ') && dated.ends_with(" Dated"), "with the time known, the clock names it: {dated}");
    std::env::remove_var("OSCAIRN_TIME");
    std::env::remove_var("OSCAIRN_DATA_HOME");
    let _ = fs::remove_dir_all(&root);
}

// What the session rendered, taken against what the recorder wrote, sample for sample, with no audio device (recording.cpp,
// RFC 0020 steps 1 to 3). The data folder and the environment are the process's: the tests above lock `ONE_AT_A_TIME`, these
// lock it and `Home` too.

struct Wav {
    channels: u16,
    rate: u32,
    samples: Vec<f32>,
    valid: bool,
}
/// A 32-bit float WAV as the recorder writes it, and whether its header says what it holds.
fn read_wav(path: &Path) -> Wav {
    let b = fs::read(path).unwrap_or_default();
    let u32_at = |at: usize| b.get(at..at + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]));
    let u16_at = |at: usize| b.get(at..at + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]));
    // RIFF, then room for RF64's ds64, fmt, fact and data.
    if b.len() < 94 || &b[0..4] != b"RIFF" || &b[8..16] != b"WAVEJUNK" || &b[86..90] != b"data" {
        return Wav { channels: 0, rate: 0, samples: Vec::new(), valid: false };
    }
    let (channels, bytes) = (u16_at(58), u32_at(90) as usize);
    let valid = u16_at(56) == 3 && u16_at(70) == 32 && u32_at(4) as usize == 86 + bytes && b.len() == 94 + bytes && u32_at(82) as usize * usize::from(channels) * 4 == bytes;
    let samples = b[94..].chunks_exact(4).map(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]])).collect();
    Wav { channels, rate: u32_at(60), samples, valid }
}
/// A Standard MIDI File's tracks: (tick, bytes) of each event, metas left out but the tempo.
fn read_midi(path: &Path) -> Vec<Vec<(u32, Vec<u8>)>> {
    let b = fs::read(path).unwrap_or_default();
    let mut tracks = Vec::new();
    if b.len() < 14 || &b[0..4] != b"MThd" {
        return tracks;
    }
    let mut at = 14;
    let vlq = |at: &mut usize| {
        let mut v = 0_u32;
        loop {
            let c = b.get(*at).copied().unwrap_or(0);
            *at += 1;
            v = v << 7 | u32::from(c & 0x7F);
            if c & 0x80 == 0 {
                return v;
            }
        }
    };
    while at + 8 <= b.len() && &b[at..at + 4] == b"MTrk" {
        let len = u32::from_be_bytes([b[at + 4], b[at + 5], b[at + 6], b[at + 7]]) as usize;
        let end = (at + 8 + len).min(b.len());
        at += 8;
        let mut events = Vec::new();
        let mut tick = 0_u32;
        while at < end {
            tick += vlq(&mut at);
            let status = b[at];
            at += 1;
            if status == 0xFF {
                let kind = b[at];
                at += 1;
                let n = vlq(&mut at) as usize;
                if kind == 0x51 {
                    events.push((tick, vec![0xFF, 0x51, b[at], b[at + 1], b[at + 2]]));
                }
                at += n;
                continue;
            }
            let data = if matches!(status & 0xF0, 0xC0 | 0xD0) { 1 } else { 2 };
            let mut e = vec![status];
            e.extend_from_slice(&b[at..at + data]);
            at += data;
            events.push((tick, e));
        }
        tracks.push(events);
    }
    tracks
}

/// A Session rendering block by block, keeping what Main played (interleaved) while `keep`.
struct Render {
    s: Rig,
    main: Vec<f32>,
    keep: bool,
}
impl Render {
    fn new(s: Rig) -> Render {
        Render { s, main: Vec::new(), keep: true }
    }
    fn block(&mut self, frames: u32, events: &[Event]) -> Res {
        self.s.service()?;
        let (mut l, mut r) = ([0.0_f32; 512], [0.0_f32; 512]);
        if !self.s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], frames, events, &[], &[]) {
            return Err("render".into());
        }
        if self.keep {
            self.main.extend(l.iter().zip(&r).take(frames as usize).flat_map(|(l, r)| [*l, *r]));
        }
        Ok(())
    }
    fn frames(&self) -> usize {
        self.main.len() / 2
    }
    /// Blocks of `frames` until Main has `until` frames.
    fn to(&mut self, until: usize, frames: u32) -> Res {
        while self.frames() < until {
            self.block(frames, &[])?;
        }
        Ok(())
    }
}
/// A take ended (by `stop`) and waited for: the audio thread ends it at the next block.
fn finish(r: &mut Render, take: u32, stop: bool, through: bool) -> Res<Take> {
    if stop {
        r.s.record_stop(take).map_err(|e| format!("{e:?}"))?;
    }
    let keep = r.keep;
    r.keep = keep && through;
    r.block(16, &[])?;
    r.keep = keep;
    for _ in 0..2000 {
        r.s.service()?;
        if let Some(t) = r.s.record_takes().into_iter().find(|t| t.take == take && (t.state == "done" || t.state == "failed")) {
            return Ok(t);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("the take finishes".into())
}
fn start(r: &mut Render, taps: &[RecordTap], name: &str, when: RecordWhen) -> Res<u32> {
    r.s.record_start(taps, name, when).map_err(|e| format!("{e:?}"))
}
fn tap(kind: TapKind, port: u32, part: u32, node: u32, pre_fader: bool) -> RecordTap {
    RecordTap { kind, port, part, node, pre_fader }
}
fn output() -> RecordTap {
    tap(TapKind::Output, 0, 0, 0, false)
}
fn note(on: bool, key: i16, velocity: f64, time: u32) -> Event {
    Event::note(on, key, velocity, time, 0, 0)
}
/// A Session with the Basic Synth in a part, "Lead".
fn lead(synth: &str, frames: usize) -> Res<(Render, u32, u32)> {
    let mut s = session(frames)?;
    let node = s.add("synth", synth, "org.oscairn.basic-synth")?;
    let part = s.add_part("Lead", PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    Ok((Render::new(s), part, node))
}
/// Waits (servicing) until the recorder holds no more than `bytes`.
fn rings_down_to(r: &mut Render, bytes: u64) -> Res {
    for _ in 0..400 {
        if r.s.recorder().committed_bytes() <= bytes {
            break;
        }
        r.s.service()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// Step 1's gate: a take of Main matches the render sample for sample, whatever the block sizes.
fn main_matches_render(synth: &str, max_frames: u32, sizes: &[u32]) -> Res {
    let (mut r, _, _) = lead(synth, max_frames as usize)?;
    r.keep = false;
    r.block(max_frames.min(100), &[])?; // before the take
    let take = start(&mut r, &[], "", RecordWhen::default())?;
    r.keep = true;
    let expected = (NOTE_CAPACITY * 16) as u64 + 2 * 4 * (48000 * 10 + u64::from(max_frames));
    assert_eq!(r.s.recorder().committed_bytes(), expected, "the rings are what the RFC sizes: 10 s of stereo float, a block and the notes ring");
    let mut n = 0_u64;
    let mut i = 0;
    while n < 48000 {
        let frames = sizes[i % sizes.len()];
        let events = match i {
            1 => vec![note(true, 60, 0.8, 3)],
            7 => vec![note(true, 67, 0.5, frames - 1)],
            40 => vec![note(false, 60, 0.0, 0)],
            _ => Vec::new(),
        };
        r.block(frames, &events)?;
        n += u64::from(frames);
        i += 1;
    }
    assert_eq!(r.s.recorder().committed_bytes(), expected, "the memory does not grow with the take");
    let t = finish(&mut r, take, true, false)?;
    assert!(t.state == "done" && t.error.is_empty(), "the take is done: {}", t.error);
    assert!(t.frames == n && t.overruns.is_empty(), "every frame is written, with no overrun");
    let wav = read_wav(&Path::new(&t.folder).join("Main.wav"));
    assert!(wav.valid && wav.channels == 2 && wav.rate == 48000, "Main.wav is a valid stereo float WAV");
    assert!(wav.samples == r.main, "Main.wav is the rendered output, sample for sample (block {max_frames})");
    assert!(r.main.iter().any(|v| *v != 0.0), "the synth played");
    assert!(fs::read_to_string(Path::new(&t.folder).join("take.json")).is_ok_and(|j| j.contains(r#""state":"done""#)), "take.json records the take");
    rings_down_to(&mut r, 0)?; // "done" is published a moment before the writer thread ends and service() may free its rings
    assert_eq!(r.s.recorder().committed_bytes(), 0, "the rings are freed once the take is written");
    Ok(())
}
#[test]
fn a_take_of_main_is_the_render_sample_for_sample_whatever_the_block_sizes() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-main")?;
    main_matches_render(&synth, 256, &[256, 37, 128, 1, 200])?;
    main_matches_render(&synth, 32, &[32, 5, 17])
}

/// Step 2: part taps from the fader wires, and the notes each part receives.
#[test]
fn part_taps_sum_to_main_through_fader_pan_and_mute_and_notes_are_a_midi_file() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-parts")?;
    const BLOCK: u32 = 128;
    let mut s = session(BLOCK as usize)?;
    let (a, b) = (s.add("a", &synth, "org.oscairn.basic-synth")?, s.add("b", &synth, "org.oscairn.basic-synth")?);
    let (lead, pad) = (s.add_part("Lead", PartInput::default(), None)?, s.add_part("Pad", PartInput::default(), None)?);
    s.insert_into_part(lead, 0, a, ChainPlace::default())?;
    s.insert_into_part(pad, 0, b, ChainPlace::default())?;
    s.set_part_level(lead, 0.5, false)?;
    s.set_part_pan(pad, -0.3)?;
    s.commit()?;
    let mut r = Render::new(s);
    let unknown = r.s.record_start(&[tap(TapKind::Part, 0, 99, 0, false)], "", RecordWhen::default());
    assert!(matches!(unknown, Err(oscairn_control::session::RecordError::Invalid(_))), "an unknown part is refused: {unknown:?}");
    let taps = [output(), tap(TapKind::Part, 0, lead, 0, false), tap(TapKind::Part, 0, pad, 0, false), tap(TapKind::Part, 0, lead, 0, true), tap(TapKind::Notes, 0, 0, 0, false), tap(TapKind::Notes, 0, pad, 0, false)];
    let take = start(&mut r, &taps, "", RecordWhen::default())?;
    let again = r.s.record_start(&[], "", RecordWhen::default());
    assert!(matches!(again, Err(oscairn_control::session::RecordError::Busy(_))), "one take at a time: {again:?}");
    // Notes at known samples from the take's start: 25 samples are one tick at 120 BPM.
    r.block(BLOCK, &[note(true, 60, 1.0, 100)])?;
    r.block(BLOCK, &[note(true, 64, 0.5, 0)])?;
    for _ in 0..20 {
        r.block(BLOCK, &[])?;
    }
    r.s.set_part_level(lead, 0.25, false)?; // a fader and a pan move during the take
    r.s.set_part_pan(pad, 0.4)?;
    r.s.commit()?;
    for _ in 0..20 {
        r.block(BLOCK, &[])?;
    }
    r.s.set_part_level(pad, 1.0, true)?; // and a part is muted
    r.s.commit()?;
    for i in 0..9 {
        r.block(BLOCK, &if i == 8 { vec![note(false, 60, 0.0, 25)] } else { Vec::new() })?;
    }
    let t = finish(&mut r, take, true, false)?;
    assert_eq!(t.state, "done", "the parts take is done: {}", t.error);
    assert_eq!(t.files, ["Main.wav", "Lead.wav", "Pad.wav", "Lead pre-fader.wav", "Notes.mid"], "a file per tap, named after it");
    let folder = Path::new(&t.folder);
    let (main, lead_post, pad_post, lead_pre) = (read_wav(&folder.join("Main.wav")), read_wav(&folder.join("Lead.wav")), read_wav(&folder.join("Pad.wav")), read_wav(&folder.join("Lead pre-fader.wav")));
    assert!(main.samples == r.main, "Main is the render");
    // Exactly: the recorder's taps and the graph's mix do the same arithmetic, neither fusing a multiply-add.
    let sums = lead_post.samples.len() == main.samples.len() && pad_post.samples.len() == main.samples.len() && lead_post.samples.iter().zip(&pad_post.samples).zip(&main.samples).all(|((l, p), m)| l + p == *m);
    assert!(sums, "the post-fader taps of the parts playing to Main sum to Main, through a fader move, a pan move and a mute");
    let from = 2 * 43 * BLOCK as usize; // the mute ramps across block 42
    assert!(pad_post.samples.get(from..).is_some_and(|rest| rest.iter().all(|v| *v == 0.0)), "a muted part records silence after its fader");
    let before = 2 * 22 * BLOCK as usize;
    assert!(lead_pre.samples.len() == main.samples.len() && lead_post.samples[..before].iter().zip(&lead_pre.samples).all(|(post, pre)| *post == *pre * 0.5), "pre-fader is the part before its level");
    assert!(lead_pre.samples[..before].iter().any(|v| *v != 0.0), "and it sounds");
    let midi = read_midi(&folder.join("Notes.mid"));
    assert_eq!(midi.len(), 3, "a tempo track and a track per note tap");
    assert_eq!(midi[0].first(), Some(&(0, vec![0xFF, 0x51, 0x07, 0xA1, 0x20])), "the tempo map starts at 120 BPM");
    let expected = [(4, vec![0x90, 60, 127]), (5, vec![0x90, 64, 64]), ((50 * 128 + 25) / 25, vec![0x80, 60, 0])];
    for track in [1, 2] {
        assert_eq!(midi[track], expected, "each note tap has the three events (track {track})");
    }
    assert!(fs::read_to_string(folder.join("take.json")).is_ok_and(|j| j.contains(r#""firstNote":100"#)), "take.json keeps the first note's exact sample");
    Ok(())
}

/// An input port, a plugin's output port and a part are taps: the input's second port is recorded as it came in, and the
/// part before its fader is the plugin's port.
#[test]
fn an_input_port_and_a_plugins_output_port_are_taps_named_after_them() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-node")?;
    let port = |id, channels| Port { id, channels };
    let mut s = Session::with_layout(48000.0, 64, vec![port(4, 2), port(5, 1)], vec![port(0, 2)])?;
    let audio = s.take_audio().ok_or("a Session has its audio side")?;
    let mut s = Rig { audio, s };
    let node = s.add("synth", &synth, "org.oscairn.basic-synth")?;
    let part = s.add_part("Lead", PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    let mut r = Render::new(s);
    assert!(start(&mut r, &[tap(TapKind::Input, 6, 0, 0, false)], "", RecordWhen::default()).is_err(), "an unknown input port is refused");
    let take = start(&mut r, &[tap(TapKind::Input, 5, 0, 0, false), tap(TapKind::Node, 0, 0, node, false), tap(TapKind::Part, 0, part, 0, true)], "", RecordWhen::default())?;
    let mut fed = Vec::new();
    for b in 0..10_u16 {
        r.s.service()?;
        let mic: Vec<f32> = (0..64).map(|i| f32::from(b * 64 + i) / 1000.0).collect();
        let (other, mut left, mut right) = ([9.0_f32; 64], [0.0_f32; 64], [0.0_f32; 64]);
        let events = if b == 0 { vec![note(true, 60, 1.0, 0)] } else { Vec::new() };
        let inputs = [other.as_ptr(), other.as_ptr(), mic.as_ptr()];
        let ok = forbid_allocation(|| r.s.audio.process_with(&inputs, &[left.as_mut_ptr(), right.as_mut_ptr()], 64, &events, &[], &[]));
        assert!(ok, "render with an input");
        fed.extend(mic);
    }
    let t = finish(&mut r, take, true, false)?;
    assert_eq!(t.files, ["Input.wav", "synth Main.wav", "Lead pre-fader.wav"], "files named after the port and the plugin");
    let wav = |name: &str| read_wav(&Path::new(&t.folder).join(name));
    let (input, out, pre) = (wav("Input.wav"), wav("synth Main.wav"), wav("Lead pre-fader.wav"));
    assert!(input.valid && input.channels == 1 && input.samples == fed, "the input tap is what came in");
    assert!(out.samples.iter().any(|v| *v != 0.0) && out.samples == pre.samples, "the plugin's port is the part before its fader");
    Ok(())
}

/// The control protocol: start, status, notifications, stop, sizes, storage and export over JSON-RPC.
#[test]
fn the_record_protocol_start_status_notifications_takes_and_export() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = Home::new("recording-protocol")?;
    let (mut r, part, _) = lead(&synth, 128)?;
    let mut rpc = JsonRpc::new();
    assert!(call(&mut rpc, &mut r.s, "record.start", r#"{"taps":[{"kind":"part","part":7}]}"#).contains(r#""code":-32007"#), "an unknown tap is -32007");
    let started = call(&mut rpc, &mut r.s, "record.start", &format!(r#"{{"taps":[{{"kind":"output","port":0}},{{"kind":"part","part":{part},"fader":"pre"}},{{"kind":"notes"}}],"name":"Lick"}}"#));
    assert_eq!(started, r#"{"jsonrpc":"2.0","id":1,"result":{"take":1}}"#, "record.start");
    assert!(call(&mut rpc, &mut r.s, "record.start", "{}").contains(r#""reason":"busy""#), "a second take is refused as busy");
    assert!(call(&mut rpc, &mut r.s, "subscribe", r#"{"topics":["params.changed","transport","graph.changed","status","record"]}"#).contains(r#""accepted":true"#), "the record topic, with the other four");
    for _ in 0..4 {
        r.block(128, &[])?;
    }
    let notified = |r: &mut Render, rpc: &mut JsonRpc, now: u64, what: &str| rpc.notifications(&mut r.s, now).iter().any(|n| n.contains(r#""method":"record""#) && n.contains(what));
    assert!(notified(&mut r, &mut rpc, 1, r#"{"take":1,"state":"recording""#), "the record topic sends the take recording");
    assert!(!notified(&mut r, &mut rpc, 2, r#""take":1"#), "at most 10 times a second");
    let got = call(&mut rpc, &mut r.s, "record.get", "{}");
    assert!(got.contains(r#""recording":1,"retro":{"seconds":0},"takes":["#) && got.contains(r#"{"take":1,"state":"recording""#), "record.get reports the take recording: {got}");
    assert_eq!(call(&mut rpc, &mut r.s, "record.stop", r#"{"take":1}"#), r#"{"jsonrpc":"2.0","id":1,"result":{"accepted":true}}"#, "record.stop");
    let t = finish(&mut r, 1, false, false)?;
    assert!(notified(&mut r, &mut rpc, 1_000_000_000, r#"{"take":1,"state":"done""#), "and once more when it is done");
    assert!(!notified(&mut r, &mut rpc, 2_000_000_000, r#""take":1"#), "then no more");
    assert!(t.folder.contains(" Lick") && t.files.len() == 3, "the take's folder carries its name: {}", t.folder);
    let takes = call(&mut rpc, &mut r.s, "record.takes", "{}");
    assert!(takes.contains(r#""state":"done""#) && takes.contains(r#""frames":512"#), "record.takes: {takes}");
    // Size, storage left and export, for the Recorder app.
    let on_disk: u64 = t.files.iter().map(|f| fs::metadata(Path::new(&t.folder).join(f)).map_or(0, |m| m.len())).sum();
    assert!(takes.contains(&format!(r#""bytes":{on_disk}"#)) && on_disk > 0, "the take's bytes are its files' sizes: {on_disk}: {takes}");
    let storage = call(&mut rpc, &mut r.s, "record.storage", "{}");
    assert!(storage.contains(r#""free":"#) && storage.contains(r#""capacity":"#), "record.storage: {storage}");
    let drive = home.0.join("home/usb");
    fs::create_dir_all(&drive).map_err(|e| e.to_string())?;
    let job_of = |reply: &str| reply.split(r#""job":"#).nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
    let wait_for = |r: &mut Render, rpc: &mut JsonRpc, job: u32, state: &str| {
        let mut got = String::new();
        for _ in 0..400 {
            got = call(rpc, &mut r.s, "record.exportJob", &format!(r#"{{"job":{job}}}"#));
            if got.contains(&format!(r#""state":"{state}""#)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        got
    };
    let folder_arg = |d: &Path| oscairn_control::json::quote(&d.to_string_lossy());
    let exported = call(&mut rpc, &mut r.s, "record.export", &format!(r#"{{"take":1,"folder":{}}}"#, folder_arg(&drive)));
    assert!(exported.contains(r#""job":"#), "record.export starts a job: {exported}");
    fn folder_bytes(dir: &Path) -> u64 {
        fs::read_dir(dir).map_or(0, |d| d.flatten().map(|e| if e.path().is_dir() { folder_bytes(&e.path()) } else { e.metadata().map_or(0, |m| m.len()) }).sum())
    }
    let whole = folder_bytes(Path::new(&t.folder)); // the files and take.json
    let finished = wait_for(&mut r, &mut rpc, job_of(&exported), "done");
    assert!(finished.contains(r#""state":"done""#) && finished.contains(&format!(r#""copied":{whole}"#)), "the job finishes with every byte copied: {finished}");
    let copy = drive.join(Path::new(&t.folder).file_name().unwrap_or_default());
    for f in &t.files {
        assert!(fs::metadata(copy.join(f)).map(|m| m.len()).ok() == fs::metadata(Path::new(&t.folder).join(f)).map(|m| m.len()).ok(), "exported {f}");
    }
    assert!(Path::new(&t.folder).exists(), "the take stays where it was");
    assert!(call(&mut rpc, &mut r.s, "record.export", &format!(r#"{{"take":1,"folder":{}}}"#, folder_arg(&drive))).contains(r#""code":-32005"#), "an export never writes over a folder");
    assert!(call(&mut rpc, &mut r.s, "record.export", &format!(r#"{{"take":1,"folder":{}}}"#, folder_arg(Path::new(&t.folder)))).contains(r#""code":-32602"#), "exporting a take into itself is refused");
    assert!(call(&mut rpc, &mut r.s, "record.export", &format!(r#"{{"take":999,"folder":{}}}"#, folder_arg(&drive))).contains(r#""code":-32602"#), "no such take is -32602");
    assert!(call(&mut rpc, &mut r.s, "record.export", r#"{"take":1,"folder":"relative"}"#).contains(r#""code":-32602"#), "a folder that is not there is -32602");
    assert!(call(&mut rpc, &mut r.s, "record.exportJob", r#"{"job":999}"#).contains(r#""code":-32602"#), "no such export is -32602");
    // A slow copy runs beside the control thread: a request sent meanwhile is answered at once, a second export of the same take is
    // refused while one runs, and a cancel leaves nothing on the drive.
    let slow = home.0.join("home/usb-slow");
    fs::create_dir_all(&slow).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_EXPORT_DELAY_MS", "300");
    let began = call(&mut rpc, &mut r.s, "record.export", &format!(r#"{{"take":1,"folder":{}}}"#, folder_arg(&slow)));
    std::env::remove_var("OSCAIRN_EXPORT_DELAY_MS");
    let job = job_of(&began);
    assert!(job != 0, "the slow export started: {began}");
    let before = Instant::now();
    let meanwhile = call(&mut rpc, &mut r.s, "record.takes", "{}");
    let took = before.elapsed().as_millis();
    assert!(meanwhile.contains(r#""takes":"#) && took < 100, "a request sent during the copy is not delayed: {took} ms");
    assert!(call(&mut rpc, &mut r.s, "record.exportJob", &format!(r#"{{"job":{job}}}"#)).contains(r#""state":"running""#), "the copy is still running");
    assert!(call(&mut rpc, &mut r.s, "record.export", &format!(r#"{{"take":1,"folder":{}}}"#, folder_arg(&slow))).contains(r#""reason":"busy""#), "a second export of the take is refused while one runs");
    assert!(call(&mut rpc, &mut r.s, "record.exportCancel", &format!(r#"{{"job":{job}}}"#)).contains(r#""accepted":true"#), "record.exportCancel");
    assert!(wait_for(&mut r, &mut rpc, job, "canceled").contains(r#""state":"canceled""#), "the job ends canceled");
    let empty = || fs::read_dir(&slow).is_ok_and(|mut d| d.next().is_none());
    assert!(empty(), "a canceled export leaves nothing on the drive");
    // The Session going cancels an export and waits for it.
    std::env::set_var("OSCAIRN_EXPORT_DELAY_MS", "300");
    let began = call(&mut rpc, &mut r.s, "record.export", &format!(r#"{{"take":1,"folder":{}}}"#, folder_arg(&slow)));
    std::env::remove_var("OSCAIRN_EXPORT_DELAY_MS");
    let copying = Instant::now();
    while empty() && copying.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!empty(), "the copy has begun: {began}");
    drop(r);
    assert!(empty(), "once the Session is gone its export has ended, with nothing left on the drive");
    Ok(())
}

fn when(from: RecordFrom, seconds: f64, until: RecordUntil, length: f64) -> RecordWhen {
    RecordWhen { from, seconds, until, length, keep_going: false }
}
fn last_seconds(seconds: f64) -> RecordWhen {
    when(RecordFrom::SecondsAgo, seconds, RecordUntil::Stop, 0.0)
}
fn is_busy(e: &oscairn_control::session::RecordError) -> bool {
    matches!(e, oscairn_control::session::RecordError::Busy(_))
}

/// Step 3: the retroactive rings, armed outside any take. Capture saves the last seconds of Main as rendered, sample for sample,
/// and the notes played in them; the rings' memory is fixed, counted as committed memory in the budget (RFC 0025), and a buffer
/// past the budget is refused.
#[test]
fn the_retroactive_rings_are_counted_memory_and_a_capture_is_the_last_seconds_of_the_render() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-retro")?;
    const BLOCK: u32 = 128;
    let (mut r, part, _) = lead(&synth, BLOCK as usize)?;
    r.s.set_budget(oscairn_control::session::Budget { cpu: 0.9, memory: 1 << 30, ..Default::default() })?;
    let before = r.s.memory_state().committed;
    r.s.record_retro(4.0, &[]).map_err(|e| format!("{e:?}"))?; // Main and the notes entering the graph
    let rings = 2 * 4 * (4 * 48000 + u64::from(BLOCK)) + (NOTE_CAPACITY * 16) as u64;
    assert_eq!(r.s.recorder().committed_bytes(), rings, "the retroactive rings are 4 s of stereo float, a block and the notes ring");
    assert_eq!(r.s.memory_state().committed, before + rings, "and they are committed memory in the budget");
    assert_eq!(r.s.record_retro_seconds(), 4.0, "the buffer's length reads back");
    assert!(r.s.record_retro(3000.0, &[]).is_err() && r.s.recorder().committed_bytes() == rings && r.s.record_retro_seconds() == 4.0, "a buffer past the budget is refused, the one there kept");
    // Six seconds, so the rings lap; a note every 0.32 s.
    let mut total = 0_u64;
    let mut i = 0_i16;
    while total < 6 * 48000 {
        let mut events = Vec::new();
        if i % 120 == 7 {
            events.push(note(true, 60 + i / 120, 0.8, 5));
        }
        if i % 120 == 60 {
            events.push(note(false, 60 + i / 120, 0.0, 9));
        }
        r.block(BLOCK, &events)?;
        total += u64::from(BLOCK);
        i += 1;
    }
    assert_eq!(r.s.recorder().committed_bytes(), rings, "the memory stays the rings' while they lap");
    let take = start(&mut r, &[], "Capture", last_seconds(2.0))?;
    assert_eq!(r.s.recorder().recording(), 0, "a capture ends by itself, so a take can record beside it");
    let t = finish(&mut r, take, false, false)?;
    assert!(t.state == "done" && t.overruns.is_empty(), "the capture is done with no overrun: {} {}", t.state, t.error);
    assert!(t.start == total - 96000 && t.frames == 96000, "it is the last 2 seconds: {}+{}", t.start, t.frames);
    let wav = read_wav(&Path::new(&t.folder).join("Main.wav"));
    assert!(wav.valid && wav.samples == r.main[r.main.len() - 2 * 96000..], "Main.wav is the render's last 2 seconds, sample for sample");
    // The notes in those 2 seconds, at the ticks their samples give (25 samples a tick at 120 BPM).
    let midi = read_midi(&Path::new(&t.folder).join("Notes.mid"));
    let mut ticks: Vec<(u32, u8)> = Vec::new(); // the events the take should hold
    let (mut i, mut at) = (0_u64, 0_u64);
    while at < total {
        if i % 120 == 7 && at + 5 >= total - 96000 {
            ticks.push((((at + 5 - (total - 96000)) as f64 / 25.0).round() as u32, 0x90));
        }
        if i % 120 == 60 && at + 9 >= total - 96000 {
            ticks.push((((at + 9 - (total - 96000)) as f64 / 25.0).round() as u32, 0x80));
        }
        i += 1;
        at += u64::from(BLOCK);
    }
    assert_eq!(midi.len(), 2, "a tempo track and the notes");
    assert_eq!(midi[1].len(), ticks.len(), "the notes played in the last 2 seconds");
    for (i, (event, (tick, status))) in midi[1].iter().zip(&ticks).enumerate() {
        assert!(event.0 == *tick && event.1[0] == *status, "note event {i} at tick {}", event.0);
    }
    rings_down_to(&mut r, rings)?;
    assert_eq!(r.s.recorder().committed_bytes(), rings, "after the capture, only the rings");
    // More than the buffer holds: as much as it holds, less what the writer needs to begin.
    let id = start(&mut r, &[], "", last_seconds(60.0))?;
    let longest = finish(&mut r, id, false, false)?;
    assert!(longest.state == "done" && longest.overruns.is_empty() && (2 * 48000..=4 * 48000).contains(&longest.frames), "a capture longer than the buffer is what it holds: {}", longest.frames);
    // A tap the buffer does not hold has no past.
    let refused = r.s.record_start(&[tap(TapKind::Part, 0, part, 0, false)], "", last_seconds(2.0));
    assert!(matches!(refused, Err(oscairn_control::session::RecordError::Retro(_))), "a capture of a tap the buffer does not hold is refused: {refused:?}");
    // Over the protocol: record.retro and its refusal, a capture with from, and record.get's retro.
    let mut rpc = JsonRpc::new();
    assert!(call(&mut rpc, &mut r.s, "record.retro", r#"{"seconds":3000}"#).contains(r#""reason":"memory""#), "record.retro past the budget is -32007 memory");
    assert!(call(&mut rpc, &mut r.s, "record.get", "{}").contains(r#""retro":{"seconds":4}"#), "record.get reports the buffer");
    let reply = call(&mut rpc, &mut r.s, "record.start", r#"{"from":{"secondsAgo":1},"name":"Over the socket"}"#);
    assert!(reply.contains(r#""take":"#), "record.start from seconds ago: {reply}");
    rings_down_to(&mut r, rings)?;
    let on = r.s.memory_state().committed;
    for _ in 0..400 {
        // refused while the capture over the socket still reads the rings
        match r.s.record_retro(0.0, &[]) {
            Err(e) if is_busy(&e) => {
                r.s.service()?;
                std::thread::sleep(Duration::from_millis(5));
            }
            other => {
                other.map_err(|e| format!("{e:?}"))?;
                break;
            }
        }
    }
    rings_down_to(&mut r, 0)?;
    assert!(r.s.recorder().committed_bytes() == 0 && on - r.s.memory_state().committed == rings, "turned off, the rings go and the budget no longer counts them");
    Ok(())
}

/// A set-length capture taken while an open-ended take records: stop() ends the take recording, not the capture started last,
/// and the capture keeps its whole length.
#[test]
fn stop_ends_the_open_take_not_the_capture_beside_it() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-stop")?;
    const BLOCK: u32 = 128;
    let (mut r, _, _) = lead(&synth, BLOCK as usize)?;
    r.block(BLOCK, &[])?;
    let before = r.frames();
    let take = start(&mut r, &[], "Song", RecordWhen::default())?; // until stopped
    let capture = start(&mut r, &[output()], "Mid take", when(RecordFrom::Now, 0.0, RecordUntil::Seconds, 0.5))?;
    while r.frames() - before < 24000 + BLOCK as usize {
        r.block(BLOCK, &[])?;
    }
    r.s.record_stop(take).map_err(|e| format!("{e:?}"))?; // the take recording, not the capture
    let stopped = r.frames();
    r.to(stopped + 24000, BLOCK)?; // let the capture's files close
    let t = finish(&mut r, take, false, false)?;
    assert_eq!(t.state, "done", "stop() closes the take recording even with a capture in flight");
    assert_eq!(t.frames as usize, stopped - before, "the take holds every frame up to the stop");
    let c = finish(&mut r, capture, false, false)?;
    assert!(c.state == "done" && c.frames == 24000 && c.overruns.is_empty(), "the capture keeps its half second beside it: {} {}", c.state, c.frames);
    Ok(())
}

/// The taps kept so a take follows edits go when it ends, not at the next edit: until then every service pass compared the
/// wire list (issue 876).
#[test]
fn a_finished_takes_taps_are_let_go_without_an_edit() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-taps-let-go")?;
    const BLOCK: u32 = 128;
    let (mut r, _, _) = lead(&synth, BLOCK as usize)?;
    let take = start(&mut r, &[], "Song", RecordWhen::default())?;
    r.block(BLOCK, &[])?;
    r.s.service()?;
    assert_eq!(r.s.record_taps_kept(), 1, "kept while it records");
    let t = finish(&mut r, take, true, false)?;
    assert_eq!(t.state, "done");
    assert_eq!(r.s.record_taps_kept(), 0, "let go once it is stopped");
    Ok(())
}

/// A set-length capture follows edits as a take until stopped does: its part's fader moves halfway through, and what it records
/// after its fader moves with it.
#[test]
fn a_capture_follows_a_fader_move() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-edits")?;
    const BLOCK: u32 = 128;
    let (mut r, part, _) = lead(&synth, BLOCK as usize)?;
    r.s.set_part_level(part, 0.5, false)?;
    r.s.commit()?;
    r.keep = false;
    let capture = start(&mut r, &[tap(TapKind::Part, 0, part, 0, false), tap(TapKind::Part, 0, part, 0, true)], "Edited", when(RecordFrom::Now, 0.0, RecordUntil::Seconds, 0.25))?;
    r.block(BLOCK, &[note(true, 60, 1.0, 0)])?;
    for _ in 0..20 {
        r.block(BLOCK, &[])?;
    }
    r.s.set_part_level(part, 0.25, false)?; // the fader moves during the capture
    r.s.commit()?;
    for _ in 0..100 {
        r.block(BLOCK, &[])?;
    }
    let c = finish(&mut r, capture, false, false)?;
    assert_eq!(c.state, "done", "the capture is done: {}", c.error);
    let folder = Path::new(&c.folder);
    let (post, pre) = (read_wav(&folder.join("Lead.wav")), read_wav(&folder.join("Lead pre-fader.wav")));
    assert!(post.samples.len() == pre.samples.len() && post.samples.len() == 2 * 12000, "a quarter second");
    let first = 2 * 20 * BLOCK as usize;
    let after = 2 * 40 * BLOCK as usize;
    assert!(post.samples[..first].iter().zip(&pre.samples).all(|(p, q)| *p == *q * 0.5), "before the move the post-fader tap is half");
    assert!(post.samples[after..].iter().zip(&pre.samples[after..]).all(|(p, q)| *p == *q * 0.25), "after it, a quarter");
    assert!(pre.samples[after..].iter().any(|v| *v != 0.0), "and the part sounds");
    Ok(())
}

/// A capture reading the retroactive rings must not be killed by a change to that buffer while it still reads it: the change is
/// refused until the capture finishes.
#[test]
fn a_change_to_the_buffer_waits_for_the_capture_reading_it() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-change")?;
    const BLOCK: u32 = 128;
    let (mut r, _, _) = lead(&synth, BLOCK as usize)?;
    r.s.record_retro(2.0, &[]).map_err(|e| format!("{e:?}"))?;
    r.to(96000, BLOCK)?; // enough past for the capture's start
    let cap = when(RecordFrom::SecondsAgo, 0.1, RecordUntil::Seconds, 2.0); // ends 1.9 s in the future
    let begin = r.frames();
    let capture = start(&mut r, &[], "Spans the change", cap)?;
    // It shows frames once it writes its first chunk, a second from the start: rendered, then waited for.
    r.to(begin - 4800 + 48000 + BLOCK as usize, BLOCK)?;
    let mut settled = false; // the writer has fixed its start, so its end is set
    for _ in 0..400 {
        r.s.service()?;
        settled = r.s.record_takes().iter().any(|t| t.take == capture && t.frames > 0);
        if settled {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(settled, "the capture's writer fixed its start");
    let change = r.s.record_retro(0.0, &[]);
    assert!(change.as_ref().err().is_none_or(is_busy) || r.s.record_retro_seconds() == 2.0, "the buffer's change waits for the capture, refused or kept feeding its rings");
    r.to(begin + 96000 - 4800 + BLOCK as usize, BLOCK)?; // to the capture's end: it began 0.1 s ago
    let t = finish(&mut r, capture, false, false)?;
    assert!(t.state == "done" && t.frames == 96000 && t.overruns.is_empty(), "the 2 s capture finishes: {} {}", t.state, t.frames);
    r.s.record_retro(0.0, &[]).map_err(|e| format!("{e:?}"))?; // once the take is done, the change goes through
    rings_down_to(&mut r, 0)?;
    assert_eq!(r.s.recorder().committed_bytes(), 0, "and the rings go after");
    Ok(())
}

/// Step 3's gate, offline: a take from the next bar starts on the bar line's exact sample, and one from the last bar reads the
/// retroactive rings back to it; both for a length in bars or seconds.
#[test]
fn a_take_from_the_next_or_last_bar_starts_on_the_bar_lines_sample() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = Home::new("recording-bars")?;
    const BLOCK: u32 = 128;
    let (mut r, _, _) = lead(&synth, BLOCK as usize)?;
    r.s.set_tempo(120.0)?;
    r.s.set_playing(true); // a bar of 4 beats is 96000 samples
    r.s.record_retro(4.0, &[]).map_err(|e| format!("{e:?}"))?;
    r.block(BLOCK, &[note(true, 64, 0.9, 3)])?;
    r.to(50000, BLOCK)?;
    let next = when(RecordFrom::NextBar, 0.0, RecordUntil::Bars, 1.0);
    let a = start(&mut r, &[output()], "Next bar", next)?;
    let state = r.s.record_takes().into_iter().find(|t| t.take == a).map(|t| t.state).unwrap_or_default();
    assert_eq!(state, "waiting", "it waits for the bar line");
    r.to(2 * 96000 + 1000, BLOCK)?;
    let mut t = finish(&mut r, a, false, true)?;
    assert!(t.state == "done" && t.start == 96000 && t.frames == 96000, "from the next bar for a bar: starts on its exact sample, {}+{}", t.start, t.frames);
    let mut wav = read_wav(&Path::new(&t.folder).join("Main.wav"));
    assert!(wav.valid && wav.samples == r.main[2 * 96000..4 * 96000], "and holds that bar of the render");
    // Just after the downbeat at 192000: from the last bar, half a second, out of the rings.
    let b = start(&mut r, &[], "Last bar", when(RecordFrom::LastBar, 0.0, RecordUntil::Seconds, 0.5))?;
    r.to(2 * 96000 + 30000, BLOCK)?;
    t = finish(&mut r, b, false, true)?;
    assert!(t.state == "done" && t.start == 2 * 96000 && t.frames == 24000, "from the last bar: back to its exact sample, {}+{}", t.start, t.frames);
    wav = read_wav(&Path::new(&t.folder).join("Main.wav"));
    assert!(wav.valid && wav.samples == r.main[4 * 96000..4 * 96000 + 2 * 24000], "and holds the render from there");
    // With the transport stopped, a bar line is now.
    r.s.set_playing(false);
    r.block(BLOCK, &[])?;
    let now = r.frames();
    let c = start(&mut r, &[output()], "", next)?;
    r.to(now + 96000 + 512, BLOCK)?;
    t = finish(&mut r, c, false, true)?;
    assert_eq!(t.start as usize, now, "with the transport stopped, the next bar is now");
    Ok(())
}
