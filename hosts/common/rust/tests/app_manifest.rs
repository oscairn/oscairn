// SPDX-License-Identifier: AGPL-3.0-or-later
//! The app manifest reader (app.json, from an app's package) on real files.

use oscairn_hosts_common::app_manifest::{apps_folder, find_apps, platform, read_app_manifest, AppManifest, Offer};
use std::path::{Path, PathBuf};

const BASE: &str = r#"{"format":"oscairn.app","version":1,"id":"app.one","name":"App é","appVersion":2.5,"offers":[{"action":"play","name":7}],"asks":["play","bad action",3,true],"permissions":["audio",4],"memory":{"reserve":-4,"max":12}}"#;

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("oscairn-app-manifest-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn read(&self, text: impl AsRef<[u8]>) -> Result<AppManifest, String> {
        std::fs::write(self.0.join("app.json"), text).unwrap();
        read(&self.0)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn read(folder: &Path) -> Result<AppManifest, String> {
    read_app_manifest(folder).map_err(|e| String::from_utf8_lossy(&e).into_owned())
}

fn with_build(build: &str) -> String {
    format!(r#"{{"format":"oscairn.app","version":1,"id":"app.one","name":"App","builds":{{"{}":"{build}"}}}}"#, platform())
}

#[test]
fn a_manifest_is_read_whole() {
    let folder = Folder::new("whole");
    let expected = AppManifest {
        id: b"app.one".into(),
        name: "App é".into(),
        version: b"2.5".into(),
        folder: folder.0.clone(),
        executable: PathBuf::new(),
        offers: vec![Offer { action: b"play".into(), name: b"7".into() }],
        asks: vec![b"play".into(), b"3".into(), b"1".into()], // the one with a space is left out
        reserve: 0,
        maximum: 12,
        permissions: vec![b"audio".into(), b"4".into()],
    };
    assert_eq!(folder.read(BASE), Ok(expected));
    assert_eq!(folder.read(with_build("bin/app")).unwrap().executable, folder.0.join("bin/app"));
    assert_eq!(folder.read(with_build("")).unwrap().executable, PathBuf::new());
}

#[test]
fn a_manifest_that_is_wrong_is_refused() {
    let folder = Folder::new("wrong");
    assert_eq!(read(&folder.0), Err(format!("no app.json in {}", folder.0.display())));
    let changed = |from: &str, to: &str| {
        assert!(BASE.contains(from), "{from}");
        BASE.replacen(from, to, 1)
    };
    let of_length = |length: usize| format!("{BASE}{}", " ".repeat(length - BASE.len()));
    // The last that is allowed.
    for text in [changed("app.one", &"a".repeat(128)), changed("App é", &"é".repeat(64)), of_length(256 * 1024)] {
        assert!(folder.read(&text).is_ok(), "{}", &text[..80]);
    }
    for (text, why) in [
        ("[]".into(), "not a JSON object"),
        ("{".into(), "not a JSON object"),
        (changed("oscairn.app", "other"), "not a version 1"),
        (changed("\"version\":1", "\"version\":1.0"), "not a version 1"),
        (changed("app.one", ""), "an app's id"),
        (changed("app.one", &"a".repeat(129)), "an app's id"),
        (changed("app.one", "bad/id"), "an app's id"),
        (changed("App é", " \\t\\r\\n"), "an app's name"),
        (changed("App é", &"é".repeat(65)), "an app's name"),
        (changed("\"action\":\"play\"", "\"action\":\"bad action\""), "an offer"),
        (with_build("/tmp/app"), "within its folder"),
        (with_build("~/app"), "within its folder"),
        (with_build("a/../b"), "within its folder"),
        (with_build("a..b"), "within its folder"),
        (of_length(256 * 1024 + 1), "too large"),
    ] {
        let refused = folder.read(&text).expect_err(why);
        assert!(refused.contains(why), "{refused}, not {why}");
    }
}

#[test]
fn apps_are_found_by_id_and_a_broken_one_is_passed_over() {
    let root = Folder::new("find");
    for (name, text) in [("1", BASE.replace("app.one", "z.app")), ("2", BASE.replace("app.one", "a.app")), ("bad", "{".into())] {
        std::fs::create_dir(root.0.join(name)).unwrap();
        std::fs::write(root.0.join(name).join("app.json"), text).unwrap();
    }
    std::fs::create_dir(root.0.join("empty")).unwrap();
    assert_eq!(find_apps(&root.0).into_iter().map(|m| m.id).collect::<Vec<_>>(), [b"a.app", b"z.app"]);
    assert!(find_apps(&root.0.join("missing")).is_empty());
}

#[test]
fn the_apps_folder_is_beside_the_program_or_shared() {
    let beside = std::env::current_exe().unwrap().parent().unwrap().join("Apps");
    let _ = std::fs::remove_dir(&beside); // an earlier run's
    assert!(apps_folder().ends_with("share/oscairn/apps"));
    std::fs::create_dir(&beside).unwrap();
    assert_eq!(apps_folder(), beside);
    std::fs::remove_dir(&beside).unwrap();
}
