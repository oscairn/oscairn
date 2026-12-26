// SPDX-License-Identifier: AGPL-3.0-or-later
//! Extractors (RFC 0023 step 4), ported from core/control/tests/extractors.cpp (control-extractors): files of an
//! in-place type are read out of process, off the control thread, one process per file, each with a timeout, a memory
//! limit, an output limit and its stderr kept. One that hangs, crashes, floods, grows or lies costs that file its fields
//! only. Then Oscairn's own audio extractor, in the scan helper: retagging a file keeps its identity.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oscairn_clap_host::isolated::{run_isolated, Isolated, Outcome};
use oscairn_control::files::item_types::read_item_type;
use oscairn_control::files::library::LibraryQuery;
use oscairn_control::json::{self, Value};
use oscairn_control::session::LibraryQueryItem;
use oscairn_control::Session;
use oscairn_package::{sha256, Manifest};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);

fn program(variable: &str) -> Option<String> {
    let set = std::env::var(variable).ok().filter(|p| !p.is_empty());
    if set.is_none() {
        eprintln!("{variable} not set: skipped");
    }
    set
}

/// Held by the tests that run the fixture: a process started by either would write to the log the other counts.
static FIXTURE: Mutex<()> = Mutex::new(());

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Folder {
        let folder = std::env::temp_dir().join(format!("oscairn-extractors-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Folder(folder.canonicalize().unwrap())
    }
    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let file = self.0.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, bytes).unwrap();
        file
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(p: &Path) -> String {
    p.to_str().unwrap().to_owned()
}

#[test]
fn a_type_names_an_extractor_oscairn_has_and_only_in_place() {
    let named = r#"{"format":"oscairn.type","version":1,"id":"com.example.x.track","name":"T","plural":"Ts","recognize":{"extensions":[".wav"]},"storage":"in-place","folder":"Items/com.example.x.track","identity":"payload","extractor":"audio"}"#;
    assert_eq!(read_item_type(named.as_bytes()).unwrap().extractor, "audio");
    for (from, to) in [("\"audio\"", "\"python\""), ("in-place", "content")] {
        assert!(read_item_type(named.replace(from, to).as_bytes()).is_err(), "{to} is refused");
    }
}

#[test]
fn each_failed_run_ends_in_its_own_way() {
    let Some(fixture) = program("OSCAIRN_TEST_EXTRACTOR") else { return };
    let _one = FIXTURE.lock().unwrap_or_else(PoisonError::into_inner);
    let run = |name: &str, timeout: Duration, output: usize, memory: u64| -> (Isolated, Duration) {
        let began = Instant::now();
        // The process's resident memory, as ps says it in KiB.
        let resident = |pid: u32| {
            let ps = std::process::Command::new("ps").args(["-o", "rss=", "-p", &pid.to_string()]).output().unwrap();
            String::from_utf8_lossy(&ps.stdout).trim().parse::<u64>().unwrap_or(0) << 10
        };
        let arguments = [fixture.clone(), "--extract".into(), "audio".into(), format!("/music/{name}.wav")];
        (run_isolated(&arguments, timeout, output, None, memory, Some(&resident)), began.elapsed())
    };
    let (hang, took) = run("hang", Duration::from_millis(300), 4096, 0);
    assert!(hang.outcome == Outcome::TimedOut && took < 3 * SECOND, "ended at its timeout: {took:?}");
    let (crash, _) = run("crash", 5 * SECOND, 4096, 0);
    assert_eq!(crash.outcome, Outcome::Failed);
    assert!(crash.stderr_tail.contains("crashing on purpose"), "with what it wrote to stderr: {}", crash.stderr_tail);
    assert_eq!(run("flood", 5 * SECOND, 64 * 1024, 0).0.outcome, Outcome::Oversized);
    let (hog, took) = run("hog", 20 * SECOND, 4096, 128 << 20);
    assert!(hog.outcome == Outcome::OverMemory && took < 15 * SECOND, "ended at its memory limit: {:?} {took:?}", hog.outcome);
    assert_eq!(run("good-1", 5 * SECOND, 4096, 0).0.outcome, Outcome::Exited);
}

/// A library declaring the in-place type com.example.tracks.track, as a package of format 4.
fn tracks_package(folder: &Folder) -> PathBuf {
    let source = folder.0.join("source");
    folder.write(
        "source/Types/com.example.tracks/track.json",
        r#"{"format":"oscairn.type","version":1,"id":"com.example.tracks.track","name":"Track","plural":"Tracks","recognize":{"extensions":[".wav"]},"storage":"in-place","folder":"Items/com.example.tracks.track","identity":"payload","extractor":"audio","fields":[{"id":"artist","name":"Artist","facet":true},{"id":"bpm","name":"BPM"}]}"#,
    );
    let manifest = format!(
        r#"{{"format":"oscairn.package","version":4,"id":"com.example.tracks","name":"Tracks","release":"1","plugins":[],"parts":[{{"kind":"library","role":"required","id":"com.example.tracks","version":"1","name":"Tracks","listing":{{"sha256":"{}","size":1}},"installed":1,"items":[]}}]}}"#,
        "1".repeat(64)
    );
    let file = folder.0.join("Tracks.olib");
    oscairn_package::write::write(&file, &Manifest::parse(manifest.as_bytes()).unwrap(), &[source], None).unwrap();
    file
}

fn tracks(session: &mut Session) -> Vec<LibraryQueryItem> {
    session.library_query(&LibraryQuery { types: vec!["com.example.tracks.track".into()], ..LibraryQuery::default() }).unwrap().items
}

/// The tracks once `count` are listed, or those listed by `limit`.
fn listed(session: &mut Session, count: usize, limit: Duration) -> Vec<LibraryQueryItem> {
    let began = Instant::now();
    loop {
        let now = tracks(session);
        if now.len() >= count || began.elapsed() > limit {
            return now;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// The only test here that sets the environment and the process's placement policy.
#[test]
fn a_failed_extractor_costs_its_file_its_fields_only() {
    let Some(fixture) = program("OSCAIRN_TEST_EXTRACTOR") else { return };
    let _one = FIXTURE.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = Folder::new("library");
    let log = folder.0.join("runs.log");
    std::env::set_var("OSCAIRN_FIXTURE_LOG", &log);
    std::env::set_var("OSCAIRN_DATA_HOME", folder.0.join("home"));
    std::fs::create_dir_all(folder.0.join("home")).unwrap();
    let runs = || std::fs::read_to_string(&log).unwrap_or_default().lines().map(str::to_owned).collect::<Vec<_>>();

    let mut session = Session::new(48000.0, 64).unwrap();
    let mut policy = session.placement_policy();
    policy.scan = fixture; // standing in for the scan helper
    session.set_placement_policy(policy);
    session.install_archive(&text(&tracks_package(&folder)), true, &[], true, None).unwrap();

    // The memory limit the library sets, by the process's own reading: past it, not at the 10 s timeout.
    folder.write("hog/hog.wav", "hog");
    let began = Instant::now();
    session.add_library_folder(&text(&folder.0.join("hog"))).unwrap();
    assert_eq!(listed(&mut session, 1, 9 * SECOND).len(), 1, "ended at its memory limit, before its timeout: {:?}", began.elapsed());

    let bad = ["hang", "crash", "flood", "fail", "lie-json", "lie-utf8", "lie-escape", "lie-identity", "lie-none", "lie-type", "lie-long", "lie-twice"];
    for name in bad {
        folder.write(&format!("music/{name}.wav"), name);
    }
    folder.write("music/good-1.wav", "1");
    folder.write("music/set/good-2.wav", "2");
    let total = 1 + bad.len() + 2;
    let began = Instant::now();
    session.add_library_folder(&text(&folder.0.join("music"))).unwrap();
    assert!(began.elapsed() < SECOND, "adding the folder does not wait for its extractors");
    assert!(tracks(&mut session).len() < total, "files are listed as their extractor answers, not before");
    let all = listed(&mut session, total, 90 * SECOND);
    assert_eq!(all.len(), total, "every file is listed once its extractor has answered or failed");
    for t in all.iter().map(|t| &t.item) {
        if let Some(n) = t.name.strip_prefix("good-") {
            assert_eq!(t.id, format!("{}{n}", "a".repeat(63)), "{}: the extractor's identity", t.name);
            let mut fields = t.fields.clone();
            fields.sort();
            assert_eq!(fields, [("artist".to_owned(), "Fixture é".to_owned()), ("bpm".to_owned(), "120".to_owned())], "{}: but the undeclared one", t.name);
        } else {
            assert_eq!((t.id.as_str(), t.fields.len()), (sha256(t.path.as_bytes()).as_str(), 0), "{}: its path's identity and no fields", t.name);
        }
    }
    assert_eq!(runs().len(), total, "one run per file: {:?}", runs());
    session.library_rescan().unwrap();
    assert_eq!((tracks(&mut session).len(), runs().len()), (total, total), "a rescan with nothing changed runs no extractor");

    // A file changed is read again; one that hangs while the library closes is ended with it.
    let changed = folder.write("music/good-1.wav", "changed");
    std::fs::File::options().write(true).open(changed).unwrap().set_modified(std::time::SystemTime::now() + 5 * SECOND).unwrap();
    folder.write("music/hang-late.wav", "x");
    session.library_rescan().unwrap();
    let began = Instant::now();
    while runs().len() < total + 2 && began.elapsed() < 30 * SECOND {
        std::thread::sleep(Duration::from_millis(50));
        tracks(&mut session);
    }
    assert_eq!(runs().len(), total + 2, "the changed file and the new one are read: {:?}", runs());
    let began = Instant::now();
    drop(session);
    assert!(began.elapsed() < 2 * SECOND, "closing the library ends the extractor under way: {:?}", began.elapsed());
}

fn le(v: usize, n: usize) -> Vec<u8> {
    (v as u32).to_le_bytes()[..n].to_vec()
}
fn be(v: usize, n: usize) -> Vec<u8> {
    (v as u32).to_be_bytes()[4 - n..].to_vec()
}

fn wav(title: &str, audio: &[u8]) -> Vec<u8> {
    let mut info = [b"INFOINAM", &le(title.len() + 1, 4)[..], title.as_bytes(), b"\0"].concat();
    if info.len() % 2 == 1 {
        info.push(0);
    }
    let format = [le(16, 4), le(1, 2), le(2, 2), le(44100, 4), le(44100 * 4, 4), le(4, 2), le(16, 2)].concat();
    let body = [b"WAVEfmt ", &format[..], b"LIST", &le(info.len(), 4), &info, b"data", &le(audio.len(), 4), audio].concat();
    [b"RIFF", &le(body.len(), 4)[..], &body].concat()
}

fn aiff(title: &str, audio: &[u8]) -> Vec<u8> {
    let rate = b"\x40\x0e\xac\x44\0\0\0\0\0\0"; // 44100 as an 80-bit extended number
    let mut name = title.as_bytes().to_vec();
    if name.len() % 2 == 1 {
        name.push(0);
    }
    let common = [be(18, 4), be(1, 2), be(audio.len() / 2, 4), be(16, 2)].concat();
    let body = [b"AIFFCOMM", &common[..], rate, b"NAME", &be(title.len(), 4), &name, b"SSND", &be(audio.len() + 8, 4), &[0; 8], audio].concat();
    [b"FORM", &be(body.len(), 4)[..], &body].concat()
}

fn flac(title: &str, frames: &[u8]) -> Vec<u8> {
    // STREAMINFO: 48000 Hz, 2 channels, 16 bits, 96000 samples (2 seconds).
    let mut info = [0u8; 34];
    info[10..14].copy_from_slice(&[0x0b, 0xb8, 0x02, 0xf0]);
    info[14..18].copy_from_slice(&be(96000, 4));
    let comment = format!("TITLE={title}");
    let vorbis = [&le(6, 4)[..], b"Oscair", &le(1, 4), &le(comment.len(), 4), comment.as_bytes()].concat();
    [b"fLaC\0", &be(34, 3)[..], &info, b"\x84", &be(vorbis.len(), 3), &vorbis, frames].concat()
}

fn mp3(title: &str, frames: &[u8], v1: bool) -> Vec<u8> {
    let frame = [b"TIT2", &be(title.len() + 1, 4)[..], b"\0\0\x03", title.as_bytes()].concat();
    // Sizes under 128: syncsafe as they are.
    let mut out = [b"ID3\x03\0\0", &be(frame.len(), 4)[..], &frame, frames].concat();
    if v1 {
        let mut tag = [b"TAG", title.as_bytes()].concat();
        tag.resize(128, 0);
        out.extend(tag);
    }
    out
}

#[test]
fn retagging_a_file_keeps_its_identity() {
    let Some(helper) = program("OSCAIRN_TEST_SCAN") else { return };
    let folder = Folder::new("audio");
    let run = |name: &str, bytes: Vec<u8>| {
        let arguments = [helper.clone(), "--extract".into(), "audio".into(), text(&folder.write(name, bytes))];
        run_isolated(&arguments, 10 * SECOND, 64 * 1024, None, 0, None)
    };
    let extract = |name: &str, bytes: Vec<u8>| -> (String, String, String) {
        let run = run(name, bytes);
        let output = String::from_utf8(run.output).unwrap();
        assert_eq!(run.outcome, Outcome::Exited, "{name}: {output}{}", run.stderr_tail);
        let rust = oscairn_package::extract::extract("audio", &folder.0.join(name)).unwrap();
        assert_eq!(String::from_utf8(rust).unwrap(), output, "{name}: the Rust extractor answers as the helper does");
        let answer = json::parse(output.as_bytes()).unwrap();
        let string = |v: Option<&Value>| if let Some(Value::String(s)) = v { s.clone() } else { String::new() };
        (string(answer.member("identity")), string(answer.member("fields").and_then(|f| f.member("title"))), output)
    };
    let (audio, other) = (vec![0x11u8; 4000], vec![0x22u8; 4000]);
    let frames = [b"\xff\xfb\x90\x00", &audio[..]].concat();

    let (wave, title, said) = extract("one.wav", wav("One", &audio));
    assert_eq!((wave.len(), title.as_str()), (64, "One"));
    for field in ["\"rate\":44100", "\"channels\":2", "\"duration\":0.023"] {
        assert!(said.contains(field), "WAV: {field} in {said}");
    }
    assert_ne!(extract("three.wav", wav("One", &other)).0, wave, "other audio has another identity");
    for (name, first, second, titles, fields) in [
        ("wav", wav("One", &audio), wav("Second title", &audio), ["One", "Second title"], ["\"rate\":44100", "\"channels\":2"]),
        ("aiff", aiff("One", &audio), aiff("Two", &audio), ["One", "Two"], ["\"rate\":44100", ""]),
        ("flac", flac("One", &audio), flac("A longer title", &audio), ["One", "A longer title"], ["\"rate\":48000", "\"duration\":2.000"]),
        ("mp3", mp3("One", &frames, false), mp3("Two titles", &frames, true), ["One", "Two titles"], ["", ""]),
    ] {
        let one = extract(&format!("a.{name}"), first);
        let two = extract(&format!("b.{name}"), second);
        assert_eq!(one.0, two.0, "{name}: retagging keeps the identity");
        assert_eq!([one.1.as_str(), two.1.as_str()], titles, "{name}");
        assert!(fields.iter().all(|f| one.2.contains(f)), "{name}: {}", one.2);
        match name {
            "aiff" => assert_eq!(one.0, wave, "the same samples in a WAV"),
            "mp3" => assert_eq!(one.0, sha256(&frames), "that of its frames"),
            _ => {}
        }
    }
    let noise = run("noise.wav", vec![0x7f; 100]);
    assert_eq!((noise.outcome, noise.output.len()), (Outcome::Failed, 0), "a file it cannot read fails, saying nothing on stdout");
}
