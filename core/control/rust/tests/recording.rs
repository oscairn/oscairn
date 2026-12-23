// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for RFC 0049 step 4.7 (capture buffer, take discovery, rename/delete,
//! storage, export job lifecycle, `record.start`/`record.stop`/`record.play`, and the `record`
//! subscription topic).

use oscairn_control::{JsonRpc, Session};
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
    assert!(exp.contains(r#""job":1"#), "{exp}");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut done = false;
    while Instant::now() < deadline {
        let status = call(&mut rpc, &mut session, "record.exportJob", r#"{"job":1}"#);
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
