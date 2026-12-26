// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a device profile (tests/full.json: every section and field) tells the Session, and the capture buffer's kept length.

use oscairn_control::session::Session;
use oscairn_hosts_common::desktop_profile::{desktop_profile, load_profile};
use oscairn_hosts_common::profile::Profile;
use oscairn_hosts_common::session_setup::{read_capture_seconds, set_up_session, write_capture_seconds};
use std::path::PathBuf;

const FULL: &str = include_str!("full.json");
const MIB: u64 = 1 << 20;

fn full(from: &str, to: &str) -> Profile {
    assert!(FULL.contains(from), "{from}");
    Profile::parse(&FULL.replacen(from, to, 1)).unwrap()
}

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("oscairn-session-setup-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_session_is_told_the_profiles_budget_apps_repositories_and_capture_bounds() {
    let folder = Folder::new("session");
    // The only test here that makes a Session, and none reads these.
    for name in ["OSCAIRN_DATA_HOME", "OSCAIRN_CONFIG_HOME"] {
        std::env::set_var(name, &folder.0);
    }
    // An app that is a process, beside this program: its manifest's reservation counts; the UI's own apps reserve nothing (#12).
    let apps = Folder(std::env::current_exe().unwrap().parent().unwrap().join("Apps"));
    std::fs::create_dir_all(apps.0.join("setlist")).unwrap();
    let app = r#"{ "format": "oscairn.app", "version": 1, "id": "oscairn.setlist", "name": "Setlist", "memory": { "reserve": 77 } }"#;
    std::fs::write(apps.0.join("setlist/app.json"), app).unwrap();
    let new = || Session::new(48000.0, 64).unwrap();

    let mut session = new();
    set_up_session(&mut session, &full("", ""), 50 * MIB).unwrap();
    let (b, m) = (session.budget(), session.memory_state());
    assert_eq!((b.cpu, b.memory, b.margin), (0.6, 4096 * MIB * 8 / 10, 4096 * MIB / 20));
    assert_eq!([b.device, b.system, b.floor, b.available, b.app_cap].map(|n| n / MIB), [4096, 300, 900, 200, 500]);
    assert_eq!(m.shell, 50 * MIB);
    let always: Vec<_> = m.always_available.iter().map(|a| (a.app.as_str(), a.reserve / MIB)).collect();
    assert_eq!(always, [("oscairn.setlist", 77), ("oscairn.performance", 0), ("org.other", 0)]);
    let repositories = session.repositories().unwrap();
    let shipped: Vec<_> = repositories.iter().filter(|r| r.origin == "device").map(|r| (r.address.as_str(), r.name.as_str(), r.enabled)).collect();
    assert_eq!(shipped, [("https://packages.example", "R", true)]);
    assert!(!repositories.iter().any(|r| r.origin == "official" && r.enabled), "hideOfficial");
    assert_eq!((session.capture_buffer_default(), session.capture_buffer_max()), (30.0, 90.0)); // 45 s is no choice: the one below

    // The OS, the UI, the floor and the margin past the device's memory: no classes, and no apps to keep.
    let mut session = new();
    set_up_session(&mut session, &full("", ""), 5000 * MIB).unwrap();
    assert_eq!((session.budget().device, session.memory_state().always_available.len()), (0, 0));

    // What the Session refuses reaches the caller: apps that do not fit beside the margin, a repository listed twice.
    let refused = set_up_session(&mut new(), &full("\"performanceMemory\": 900", "\"performanceMemory\": 3590"), 0);
    assert!(refused.unwrap_err().contains("always-available apps need 77 MiB"));
    let mut twice = desktop_profile();
    twice.repositories = [0, 1].map(|_| full("", "").repositories.remove(0)).into();
    assert_eq!(set_up_session(&mut new(), &twice, 0), Err("https://packages.example is listed twice".into()));

    // The computer's own: no classes, 30 s of at most 120.
    let mut session = new();
    set_up_session(&mut session, &desktop_profile(), 0).unwrap();
    assert_eq!((session.budget().cpu, session.budget().device), (0.9, 0));
    assert_eq!((session.capture_buffer_default(), session.capture_buffer_max()), (30.0, 120.0));
}

#[test]
fn the_kept_capture_length_is_a_choice_the_device_allows() {
    let folder = Folder::new("capture");
    let configuration = folder.0.join("a/configuration");
    let (device, desktop) = (full("", ""), desktop_profile()); // 45 s of at most 90; 30 s of at most 120
    let read = || (read_capture_seconds(&configuration, &device), read_capture_seconds(&configuration, &desktop));
    assert_eq!(read(), (30.0, 30.0), "nothing kept");
    for (seconds, kept) in [(0.0, (0.0, 0.0)), (12.5, (10.0, 10.0)), (60.0, (60.0, 60.0)), (119.6, (60.0, 120.0)), (1e9, (60.0, 120.0))] {
        write_capture_seconds(&configuration, seconds).unwrap();
        assert_eq!(read(), kept, "{seconds}");
    }
    let long = "6".repeat(5000);
    for (text, kept) in [
        (&b" 60 \n"[..], 60.0),
        (b"000120", 120.0),
        (b"14.99", 10.0),
        (b"9.99", 0.0),
        (b"30.9.9", 30.0),
        (b".", 0.0),
        // What is no length: the default.
        (b"", 30.0),
        (b"-60", 30.0),
        (b"6e1", 30.0),
        (b"60 s", 30.0),
        (b"\xff6", 30.0),
        (long.as_bytes(), 30.0),
    ] {
        std::fs::write(configuration.join("capture"), text).unwrap();
        assert_eq!(read_capture_seconds(&configuration, &desktop), kept, "{}", String::from_utf8_lossy(&text[..text.len().min(20)]));
    }
}

#[test]
fn a_profile_is_loaded_by_name_or_file() {
    let folder = Folder::new("load");
    let load = |name: &str, text: &[u8]| {
        std::fs::write(folder.0.join(name), text).unwrap();
        load_profile(folder.0.join(name).to_str().unwrap())
    };
    let desktop = load_profile("").unwrap();
    assert_eq!((desktop.base.id.as_str(), load_profile("desktop").unwrap().base.id.as_str()), ("desktop", "desktop"));
    assert!(desktop.compute.cores >= 1 && desktop.compute.memory >= 256, "{} cores, {} MiB", desktop.compute.cores, desktop.compute.memory);
    assert_eq!(load_profile("fantom-07").unwrap().base.id, "fantom-07");
    assert!(load_profile("smk37-elite").unwrap_err().contains("is a controller's profile"));
    assert_eq!(load("full.json", FULL.as_bytes()).unwrap().base.name, "Full é");
    // 64 KiB is read, a byte more is not.
    let of_length = |length: usize| format!("{FULL}{}", " ".repeat(length - FULL.len()));
    assert!(load("last.json", of_length(65536).as_bytes()).is_ok());
    assert!(load("long.json", of_length(65537).as_bytes()).unwrap_err().contains("larger than 64 KiB"));
    assert_eq!(load("latin.json", b"{\"name\":\"\xe9\"}").map(|_| ()), Err("profile: not valid JSON".into()));
    for missing in ["no-such-device", folder.0.to_str().unwrap()] {
        assert!(load_profile(missing).unwrap_err().contains("no profile named"), "{missing}");
    }
}
