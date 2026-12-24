// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0023 step 5's gate, ported from core/control/tests/library_scale.cpp (control-library-scale): 50,000 items indexed
//! in place. A rescan with nothing changed reads no file (every file is unreadable, and all stay listed); a search answers
//! within 50 ms; an index damaged or out of date is made again from the files, not trusted. A debug or sanitizer build lists
//! 5,000 and checks no time. The type is put in the data folder as an install leaves it; installing is packages_install.rs's.
#![cfg(unix)] // file modes
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use oscairn_control::files::item_types::built_in;
use oscairn_control::files::library::{Library, LibraryQuery, LibraryResult};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

const TYPE: &str = r#"{"format":"oscairn.type","version":1,"id":"com.example.scale.track","name":"Track","plural":"Tracks","recognize":{"extensions":[".wav"]},"storage":"in-place","folder":"Items/com.example.scale.track","identity":"content"}"#;
const PER_FOLDER: usize = 100;
const SLOW: bool = cfg!(any(debug_assertions, feature = "sanitized"));
const FOLDERS: usize = if SLOW { 50 } else { 500 };
const TOTAL: usize = FOLDERS * PER_FOLDER;

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn open(home: &Path) -> Library {
    Library::new(home, built_in(), "").unwrap() // no extractors here
}

fn tracks(library: &Library, text: &str, limit: u32) -> LibraryResult {
    library.query(&LibraryQuery { types: vec!["com.example.scale.track".into()], text: text.into(), limit, ..LibraryQuery::default() })
}

fn total(library: &Library, text: &str) -> usize {
    tracks(library, text, 200).total as usize
}

fn allow(music: &Path, mode: u32) {
    for folder in std::fs::read_dir(music).unwrap() {
        for file in std::fs::read_dir(folder.unwrap().path()).unwrap() {
            std::fs::set_permissions(file.unwrap().path(), std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }
}

/// The fastest of five.
fn best(mut run: impl FnMut()) -> Duration {
    (0..5)
        .map(|_| {
            let start = Instant::now();
            run();
            start.elapsed()
        })
        .min()
        .unwrap()
}

#[test]
fn fifty_thousand_items_in_place() {
    let root = std::env::temp_dir().join(format!("oscairn-library-scale-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (music, home) = (root.join("music"), root.join("home"));
    for n in 0..TOTAL {
        write(&music.join(format!("folder {}/track {n}.wav", n / PER_FOLDER)), format!("audio {n}").as_bytes());
    }
    write(&home.join("Types/com.example.scale/com.example.scale.track.json"), TYPE.as_bytes());
    // The library that brought the type: without it the type is forgotten once no item uses it.
    write(&home.join("Libraries/com.example.scale/library.json"), br#"{"id":"com.example.scale","name":"Scale"}"#);
    {
        let mut library = open(&home);
        library.add_folder(music.to_str().unwrap()).unwrap();
        assert_eq!(total(&library, ""), TOTAL, "every file listed");
        allow(&music, 0o000);
        library.rescan();
        let unread = total(&library, "");
        allow(&music, 0o600);
        assert_eq!(unread, TOTAL, "a rescan with nothing changed reads no file");
        let expected = if TOTAL > 42_429 { 11 } else { 1 }; // 4242 and 42420..42429
        assert_eq!(total(&library, "track 4242"), expected, "a search finds what it should");
        let slowest = ["", "track 4242", "no such thing"].map(|text| best(|| drop(tracks(&library, text, 200))));
        println!("measured: {TOTAL} items: all, text, no match: {slowest:?}");
        assert!(SLOW || slowest.iter().all(|t| *t < Duration::from_millis(50)), "a search answers within 50 ms: {slowest:?}");
    }
    for file in std::fs::read_dir(home.join("library")).unwrap() {
        let path = file.unwrap().path();
        if path.file_name().unwrap() != "user.json" {
            std::fs::write(path, [b'x'; 4096]).unwrap();
        }
    }
    assert_eq!(total(&open(&home), ""), TOTAL, "a damaged index is made again");
    // A file changed and one gone while the library was closed.
    let changed = music.join("folder 0/track 0.wav");
    write(&changed, b"other audio");
    let later = std::fs::metadata(&changed).unwrap().modified().unwrap() + Duration::from_secs(5);
    std::fs::File::options().write(true).open(&changed).unwrap().set_modified(later).unwrap();
    std::fs::remove_file(music.join("folder 1/track 100.wav")).unwrap();
    let library = open(&home);
    assert_eq!(total(&library, ""), TOTAL - 1, "a file gone is not listed");
    let zero = tracks(&library, "track 0", 1000).items.into_iter().find(|i| i.name == "track 0").expect("the changed file is listed");
    assert_eq!(zero.id, oscairn_package::sha256(b"other audio"), "with what it holds now");
    assert!(tracks(&library, "track 100", 1000).items.iter().all(|i| i.name != "track 100"));
    drop(library);
    std::fs::remove_dir_all(&root).unwrap();
}
