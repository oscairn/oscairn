// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0038 steps 6 and 7's gates: a device's backup on a fresh data folder is its library byte for byte, with settings and
//! app data; on one with data nothing is overwritten; a wrong passphrase, a damaged backup or a hostile one writes nothing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
use super::restore::Restore;
use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicU32;

static N: AtomicU32 = AtomicU32::new(0);
const PASS: &str = "correct horse battery";
const SEED: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// A folder with a device (`a`), another (`b`) and a drive.
struct World(PathBuf);
impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let p = root.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

fn performance(id: &str, name: &str, tempo: u32) -> String {
    format!(r#"{{"format":"oscairn.performance","version":14,"tempo":{tempo}.0,"info":{{"id":"{id}","name":"{name}","description":""}}}}"#)
}

fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.file_type().unwrap().is_dir() {
                walk(root, &e.path(), out);
            } else {
                out.insert(e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), fs::read(e.path()).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

const SAMPLE: &[u8] = b"RIFF a sample";

impl World {
    fn new() -> World {
        let root = std::env::temp_dir().join(format!("oscairn-backup-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&root);
        let w = World(root);
        for folder in ["a", "a-config", "b", "b-config", "drive"] {
            fs::create_dir_all(w.at(folder)).unwrap();
        }
        let a = w.at("a");
        put(&a, "Performances/Lead.oscairn/performance.json", performance("lead", "Lead", 120));
        put(&a, "Performances/Lead.oscairn/nodes/1/state.bin", vec![7u8; 100_000]);
        put(&a, "Performances/.saving/performance.json", "half");
        put(&a, "Sounds/Bass.osound/sound.json", performance("bass", "Bass", 1));
        put(&a, "Setlists/Gig.osetlist/setlist.json", performance("gig", "Gig", 1));
        put(&a, "Items/com.example.dx7/Voice.ovoice/voice.json", performance("voice", "Voice", 1));
        put(&a, "recordings/2026-12-16 23-01-16/Main.wav", vec![1u8; 5000]);
        put(&a, &sample_path(), SAMPLE);
        put(&a, "assets/libraries.tsv", format!("user\t\t{}\tUser library\nmine\t\t/elsewhere/My samples\tMy samples\n", a.join("assets/user").display()));
        put(&a, "assets/samples/pack-000001.osp", "a pack");
        put(&a, &format!("assets/waveforms/{}.owf", "ab".repeat(32)), "a waveform");
        put(&a, "AppData/com.example.gig/state.json", "{\"song\":3}");
        put(&a, "AppData/com.example.gig/.cache", "x");
        put(&a, "AppOwners/com.example.gig", "com.example.gig\nkey\n");
        put(&a, "keep-tempo", "1\n");
        put(&a, "audio.json", "{\"output\":\"Desk\"}");
        put(
            &a,
            "library/user.json",
            r##"{"favorites":["lead"],"recent":["lead"],"hiddenTags":[],"tagColors":{"Live":"#ff0000"},"folders":["/nowhere/at/all"]}"##,
        );
        put(&a, "library/index.sqlite", "a cache");
        put(
            &a,
            "trust.json",
            format!(
                r#"{{"format":"oscairn.trust","version":1,"keys":[{{"key":"{}","name":"Friend","scope":["plugins","root"],"revoked":false}}]}}"#,
                "11".repeat(32)
            ),
        );
        put(
            &a,
            "repositories.json",
            format!(
                r#"{{"format":"oscairn.repositories","version":2,"seen":{{"k":{{"r":18446744073709551615}}}},"added":[{{"address":"https://example.org/r","name":"R","key":"{}"}}],"enabled":{{"https://example.org/r":true}}}}"#,
                "22".repeat(32)
            ),
        );
        put(
            &a,
            "packages.json",
            r#"{"format":"oscairn.packages","version":2,"packages":[{"id":"org.example.piano","name":"Piano","version":"1.2","repository":"https://example.org/r"}]}"#,
        );
        put(&a, "Plugins/clap/org.example.piano@1.2/x", "code");
        put(&a, "new-file.json", "{}");
        assert_eq!(
            crate::signing::write_private_file(
                &{
                    fs::create_dir_all(a.join("Keys")).unwrap();
                    a.join("Keys/mine.key")
                },
                format!("oscairn-key-1\n{SEED}\n").as_bytes()
            ),
            Some(true)
        );
        put(&w.at("a-config"), "appearance.txt", "evening-glass");
        put(&w.at("a-config"), "themes/mine/theme.json", "{}");
        w
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn backup(&self, from: &str, folder: &Path, passphrase: Option<&str>) -> Result<Value> {
        self.written(from, folder, passphrase, false)
    }
    fn written(&self, from: &str, folder: &Path, passphrase: Option<&str>, encrypt: bool) -> Result<Value> {
        write(
            &Request { home: &self.at(from), config: Some(&self.at(&format!("{from}-config"))), folder, profile: "desktop", passphrase, encrypt },
            &Progress::default(),
        )
    }
    fn encrypted(&self) -> PathBuf {
        self.written("a", &self.at("drive"), Some(PASS), true).unwrap()["folder"].as_str().unwrap().into()
    }
    fn made(&self, passphrase: Option<&str>) -> PathBuf {
        self.backup("a", &self.at("drive"), passphrase).unwrap()["folder"].as_str().unwrap().into()
    }
    fn stage(&self, folder: &Path, profile: &str, settings: bool, passphrase: Option<&str>) -> Result<Value> {
        stage(&Restore { home: &self.at("b"), folder, profile, settings, passphrase, keys: true }, &Progress::default())
    }
    /// A restore onto `b` and its next start; what the start said.
    fn restore(&self, folder: &Path, settings: bool, passphrase: Option<&str>) -> apply::Applied {
        self.stage(folder, "desktop", settings, passphrase).unwrap();
        self.start()
    }
    fn start(&self) -> apply::Applied {
        let applied = apply::apply(&self.at("b"), Some(&self.at("b-config"))).unwrap();
        for pack in applied.packs.iter().chain(&applied.waveforms) {
            assert!(pack.is_file());
        }
        apply::finish(&self.at("b")).unwrap();
        assert!(!self.at("b").join(".restore").exists());
        applied
    }
}

fn sample_path() -> String {
    format!("assets/user/{}/kick.wav", &sha256(SAMPLE)[..16])
}

fn failed(result: Result<Value>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn a_fresh_device_gets_the_library_settings_and_app_data_byte_for_byte() {
    let w = World::new();
    let made = w.backup("a", &w.at("drive"), Some(PASS)).unwrap();
    assert_eq!(made["keys"], 1);
    let left_out: Vec<&str> = made["leftOut"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(left_out, ["AppData/com.example.gig/.cache", "new-file.json", "the sample folder /elsewhere/My samples", "the folder /nowhere/at/all"]);
    let folder = w.at("drive").join("Oscairn Backup");
    assert_eq!(made["folder"], folder.to_string_lossy().as_ref());

    let applied = w.restore(&folder, true, Some(PASS));
    assert_eq!(applied.notes, Vec::<String>::new());
    assert_eq!((applied.packs.len(), applied.waveforms.len()), (1, 1), "left for the sample store to verify");
    let (a, b) = (tree(&w.at("a")), tree(&w.at("b")));
    let same: Vec<&str> = b.iter().filter(|(p, bytes)| a.get(*p) == Some(bytes)).map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        same,
        [
            "AppData/com.example.gig/state.json",
            "AppOwners/com.example.gig",
            "Items/com.example.dx7/Voice.ovoice/voice.json",
            "Keys/mine.key",
            "Performances/Lead.oscairn/nodes/1/state.bin",
            "Performances/Lead.oscairn/performance.json",
            "Setlists/Gig.osetlist/setlist.json",
            "Sounds/Bass.osound/sound.json",
            &sample_path(),
            "audio.json",
            "keep-tempo",
            "recordings/2026-12-16 23-01-16/Main.wav",
        ]
    );
    let others: Vec<&str> = b.keys().map(String::as_str).filter(|p| !same.contains(p)).collect();
    assert_eq!(
        others,
        ["assets/libraries.tsv", "library/user.json", "repositories.json", "restored-packages.json", "trust.json"],
        "no plugin code, caches or unfinished saves"
    );
    assert_eq!(b["assets/libraries.tsv"], format!("user\t\t{}\tUser library\n", w.at("b").join("assets/user").display()).into_bytes());
    let user: Value = serde_json::from_slice(&b["library/user.json"]).unwrap();
    assert_eq!(user, json!({"favorites": ["lead"], "recent": ["lead"], "hiddenTags": [], "folders": [], "tagColors": {"Live": "#ff0000"}}));
    let trust: Value = serde_json::from_slice(&b["trust.json"]).unwrap();
    assert_eq!(trust["keys"], json!([{"key": "11".repeat(32), "name": "Friend", "scope": ["plugins"], "revoked": false}]));
    let repositories: Value = serde_json::from_slice(&b["repositories.json"]).unwrap();
    assert_eq!((&repositories["added"][0]["name"], &repositories["seen"]), (&json!("R"), &json!({})), "a serial from a file never blocks updates");
    let config = tree(&w.at("b-config"));
    assert_eq!(config.keys().collect::<Vec<_>>(), ["appearance.txt", "themes/mine/theme.json"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(w.at("b/Keys/mine.key")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(apply::apply(&w.at("b"), None).is_none(), "once");
}

#[test]
fn the_review_says_what_is_in_it() {
    let w = World::new();
    let folder = w.made(None);
    let d = describe(&w.at("b"), &folder, "fantom-07", None).unwrap();
    let counts = ["performances", "sounds", "setlists", "items", "takes", "samples", "apps"].map(|k| d[k].as_u64().unwrap());
    assert_eq!(counts, [1, 1, 1, 1, 1, 3, 1]);
    assert_eq!(d["packages"], json!([{"id": "org.example.piano", "name": "Piano", "version": "1.2", "repository": "https://example.org/r", "here": false}]));
    assert_eq!(
        (&d["secrets"], &d["trusted"], &d["repositories"], &d["otherModel"]),
        (
            &json!(false),
            &json!([format!("Friend ({}: plugins)", crate::signing::key_id(&"11".repeat(32)))]),
            &json!([format!("https://example.org/r ({})", crate::signing::key_id(&"22".repeat(32)))]),
            &json!(["audio.json"])
        )
    );
    assert_eq!(describe(&w.at("a"), &folder, "desktop", None).unwrap()["packages"][0]["here"], true);
}

/// The review says every key and repository a restore adds, so a backup with more than it can say is refused, not cut short.
#[test]
fn a_backup_trusting_more_than_its_review_says_is_refused() {
    for (file, body) in [
        (
            "trust.json",
            json!({"format": "oscairn.trust", "version": 1, "keys": (0..101).map(|i| json!({"key": format!("{i:064x}"), "name": "k", "scope": ["plugins"]})).collect::<Vec<_>>()}),
        ),
        (
            "repositories.json",
            json!({"format": "oscairn.repositories", "version": 2, "added": (0..101).map(|i| json!({"address": format!("https://example.org/{i}"), "name": "r", "key": "22".repeat(32)})).collect::<Vec<_>>()}),
        ),
    ] {
        let w = World::new();
        put(&w.at("a"), file, body.to_string());
        let folder = w.made(None);
        assert!(describe(&w.at("b"), &folder, "desktop", None).is_err(), "{file}");
        assert!(w.stage(&folder, "desktop", false, None).is_err(), "{file}");
        assert!(fs::symlink_metadata(w.at("b/trust.json")).is_err() && fs::symlink_metadata(w.at("b/repositories.json")).is_err());
    }
}

/// A repository's address is taken from a backup only as the device's own checks take one: a web address or a full path.
#[test]
fn a_backups_repository_address_is_checked() {
    let key = "22".repeat(32);
    let local = if cfg!(windows) { r"C:\Volumes\Drive\repo" } else { "/Volumes/Drive/repo" };
    let added: Vec<Value> =
        ["https://", "http:///", "relative/folder", "https://a\u{1}b", "ftp://example.org", "https://example.org/ok", local]
            .iter()
            .map(|a| json!({"address": a, "name": "r", "key": key}))
            .collect();
    let mut ours = json!({});
    apply::repositories(&mut ours, &json!({"added": added}), false);
    let kept: Vec<&str> = ours["added"].as_array().unwrap().iter().map(|r| r["address"].as_str().unwrap()).collect();
    assert_eq!(kept, ["https://example.org/ok", local]);
}

#[test]
fn another_models_settings_are_not_restored() {
    let w = World::new();
    let folder = w.made(None);
    w.stage(&folder, "fantom-07", true, None).unwrap();
    w.start();
    assert!(!w.at("b/audio.json").exists());
    assert!(w.at("b/keep-tempo").exists());
}

#[test]
fn what_is_here_is_kept_beside_what_comes_back() {
    let w = World::new();
    let b = w.at("b");
    put(&b, "Performances/Lead.oscairn/performance.json", performance("lead", "Lead", 90)); // the same item, changed here
    put(&b, "Sounds/Bass.osound/sound.json", performance("other", "Bass", 2)); // another item of the same folder name
    put(&b, "Setlists/My gig.osetlist/setlist.json", performance("gig", "Gig", 1)); // the same item, in another folder
    put(&b, "recordings/2026-12-16 23-01-16/Main.wav", "another take");
    put(&b, "Keys/mine.key", "a key of this device");
    put(&b, "keep-tempo", "0\n");
    put(&b, "AppData/com.example.gig/state.json", "{\"song\":9}");
    put(&b, "AppOwners/com.example.gig", "com.example.gig\nanother\n");
    put(&b, "library/user.json", r##"{"favorites":["mine"],"recent":[],"hiddenTags":[],"tagColors":{"Live":"#00ff00"},"folders":[]}"##);
    put(
        &b,
        "trust.json",
        format!(r#"{{"format":"oscairn.trust","version":1,"keys":[{{"key":"{}","name":"Known","scope":[],"revoked":true}}]}}"#, "11".repeat(32)),
    );
    let before = tree(&b);
    let folder = w.made(Some(PASS));
    let applied = w.restore(&folder, false, Some(PASS));
    assert_eq!(applied.notes, Vec::<String>::new());
    let after = tree(&b);
    for (path, bytes) in before.iter().filter(|(p, _)| !p.ends_with("user.json") && !p.ends_with("trust.json")) {
        assert_eq!(after.get(path), Some(bytes), "{path} is as it was");
    }
    let copy = String::from_utf8(after["Performances/Lead restored.oscairn/performance.json"].clone()).unwrap();
    let id = serde_json::from_str::<Value>(&copy).unwrap()["info"]["id"].as_str().unwrap().to_owned();
    assert!(id != "lead" && id.len() == 16);
    assert_eq!(copy, performance(&id, "Lead (restored)", 120), "its other bytes, which its content hash is over, are the backup's");
    assert!(after.contains_key("Performances/Lead restored.oscairn/nodes/1/state.bin"));
    assert_eq!(after["Sounds/Bass 2.osound/sound.json"], performance("bass", "Bass", 1).into_bytes());
    assert!(!after.contains_key("Setlists/Gig.osetlist/setlist.json"), "the same item is here already");
    assert_eq!(after["recordings/2026-12-16 23-01-16 2/Main.wav"], vec![1u8; 5000]);
    assert_eq!(after["Keys/mine-2.key"], format!("oscairn-key-1\n{SEED}\n").into_bytes());
    let user: Value = serde_json::from_slice(&after["library/user.json"]).unwrap();
    assert_eq!((&user["favorites"], &user["tagColors"]["Live"]), (&json!(["mine", "lead"]), &json!("#00ff00")));
    let trust: Value = serde_json::from_slice(&after["trust.json"]).unwrap();
    assert_eq!((&trust["keys"][0]["revoked"], trust["keys"].as_array().unwrap().len()), (&json!(true), 1), "a revoked key stays revoked");

    // The same backup again brings no second copies.
    w.restore(&folder, true, Some(PASS));
    let names = |t: &BTreeMap<String, Vec<u8>>| t.keys().filter(|p| !p.starts_with("assets/")).cloned().collect::<Vec<_>>();
    let mut expected = names(&after);
    expected.push("audio.json".into());
    expected.sort();
    expected.dedup();
    assert_eq!(names(&tree(&b)), expected);
    assert_eq!(fs::read(b.join("keep-tempo")).unwrap(), b"1\n", "settings are replaced when asked");
    assert_eq!(fs::read(b.join("AppData/com.example.gig/state.json")).unwrap(), b"{\"song\":3}");
    assert_eq!(fs::read(b.join("AppOwners/com.example.gig")).unwrap(), b"com.example.gig\nkey\n");
}

#[test]
fn a_wrong_passphrase_writes_nothing_and_no_key_is_readable_without_it() {
    let w = World::new();
    let folder = w.made(Some(PASS));
    assert!(matches!(w.stage(&folder, "desktop", true, Some("not the passphrase")), Err(Error::Passphrase)));
    assert_eq!(tree(&w.at("b")).len(), 0, "nothing is written");
    let seed = crate::signing::unhex::<32>(SEED).unwrap();
    for (path, bytes) in tree(&folder) {
        for secret in [SEED.as_bytes(), &seed, b"oscairn-key-1", PASS.as_bytes()] {
            assert!(!bytes.windows(secret.len()).any(|x| x == secret), "{path}");
        }
    }
    // Without a passphrase given, the rest is restored and the keys are not.
    w.restore(&folder, true, None);
    assert!(w.at("b/keep-tempo").exists() && !w.at("b/Keys").exists());
    // A backup made without one says so and holds none.
    let w = World::new();
    let folder = w.made(None);
    assert!(!fs::read_to_string(folder.join("library.json")).unwrap().contains("secrets"));
    assert!(failed(w.stage(&folder, "desktop", true, Some(PASS))).contains("secrets"));
    assert!(failed(w.backup("a", &w.at("drive"), Some("short"))).contains("at least 8"));
    assert_eq!(fs::read_dir(w.at("drive")).unwrap().count(), 1, "the backup that failed leaves no folder");
}

#[test]
fn changed_secrets_never_open() {
    let blob = secrets::seal(PASS, b"the keys".to_vec()).unwrap();
    assert_eq!(secrets::open(PASS, &blob).unwrap(), b"the keys");
    assert_ne!(blob, secrets::seal(PASS, b"the keys".to_vec()).unwrap(), "its own salt and nonce");
    // The magic, the memory, passes and lanes asked for, the salt, the nonce, the contents and the tag.
    for (at, refused) in [(0, true), (21, true), (25, true), (29, true), (30, false), (46, false), (70, false), (blob.len() - 1, false)] {
        let mut changed = blob.clone();
        changed[at] ^= 0x80;
        match secrets::open(PASS, &changed) {
            Err(Error::Failed(why)) if refused => assert!(why.contains("not in a form"), "{at}: {why}"),
            Err(Error::Passphrase) if !refused => {}
            other => panic!("{at}: {other:?}"),
        }
    }
    let mut cheaper = blob.clone();
    cheaper[22] = 2; // fewer passes than it was sealed with
    assert!(matches!(secrets::open(PASS, &cheaper), Err(Error::Passphrase)));
    for length in 0..blob.len() {
        // (Each whole header costs a derivation: one is enough.)
        if length < 70 || length == blob.len() - 1 {
            assert!(secrets::open(PASS, &blob[..length]).is_err(), "{length}");
        }
    }
}

/// A blob gone bad on the drive, its size as it was, is written again: else the device's good copy would never be backed up.
#[test]
fn a_blob_damaged_on_the_drive_is_written_again() {
    let w = World::new();
    let folder = w.made(None);
    let take = blob_path(&folder, &sha256(&[1u8; 5000]));
    fs::write(&take, vec![2u8; 5000]).unwrap();
    assert_eq!(w.backup("a", &folder, None).unwrap()["written"], 5000);
    assert_eq!(fs::read(&take).unwrap(), vec![1u8; 5000]);
    // An encrypted one's too, by what its name opens to.
    let folder = w.encrypted();
    let (path, whole) = tree(&folder).into_iter().find(|(_, b)| b.len() as u64 == sealed::sealed_size(5000)).unwrap();
    let mut damaged = whole.clone();
    damaged[2500] ^= 1;
    fs::write(folder.join(&path), damaged).unwrap();
    assert_eq!(w.written("a", &folder, Some(PASS), true).unwrap()["written"], 5000);
    assert_eq!(fs::read(folder.join(&path)).unwrap(), whole);
}

/// About as many entries as a settings file has room for, twice: added to the device's own in linear time.
#[test]
fn a_backup_of_many_keys_and_repositories_is_merged_in_linear_time() {
    const N: usize = 50_000;
    let keys: Vec<Value> = (0..N).map(|i| json!({"key": format!("{i:064x}"), "name": "k", "revoked": i % 2 == 0})).collect();
    let added: Vec<Value> = (0..N).map(|i| json!({"address": format!("https://example.org/{i:064}"), "name": "r", "key": "22".repeat(32)})).collect();
    let (mut trusted, mut repositories) = (json!({"keys": [keys[N - 1].clone()]}), json!({"added": [added[N - 1].clone()]}));
    let start = std::time::Instant::now();
    apply::trust(&mut trusted, &Value::from_iter([("keys", [keys.clone(), keys].concat())]));
    apply::repositories(&mut repositories, &Value::from_iter([("added", [added.clone(), added].concat())]), false);
    let took = start.elapsed();
    let trusted = trusted["keys"].as_array().unwrap();
    assert_eq!((trusted.len(), trusted.iter().filter(|k| k["revoked"] == true).count()), (N, N / 2));
    assert_eq!(repositories["added"].as_array().unwrap().len(), N);
    assert!(took.as_secs() < 5, "{took:?}");
}

#[test]
fn a_second_backup_writes_only_what_changed_and_forgets_what_is_gone() {
    let w = World::new();
    let folder = w.made(None);
    let again = w.backup("a", &folder, None).unwrap();
    assert_eq!((again["written"].as_u64(), &again["folder"]), (Some(0), &json!(folder.to_string_lossy())));
    put(&w.at("a"), "Performances/New.oscairn/performance.json", "0123456789");
    fs::remove_dir_all(w.at("a/recordings")).unwrap();
    assert_eq!(w.backup("a", &folder, None).unwrap()["written"], 10);
    assert!(!blob_path(&folder, &sha256(&[1u8; 5000])).exists(), "the deleted take's bytes are gone");
    assert_eq!(describe(&w.at("b"), &folder, "desktop", None).unwrap()["takes"], 0);
    // What a restore would refuse is not taken, and is said.
    put(&w.at("a"), "audio.json", vec![b' '; MAX_SETTING as usize + 1]);
    assert!(w.backup("a", &folder, None).unwrap()["leftOut"].to_string().contains("audio.json"));
    describe(&w.at("b"), &folder, "desktop", None).unwrap();
    // Choosing the folder above makes another, beside it.
    assert!(w.made(None).ends_with("Oscairn Backup 2"));
    assert!(failed(w.backup("a", &w.at("a/Performances"), None)).contains("outside"));
}

/// The backup's manifest and listing changed, their hashes made right again: what a hostile maker would write.
fn relist(folder: &Path, change: impl Fn(&str) -> String) {
    let mut manifest: Value = serde_json::from_slice(&fs::read(folder.join("library.json")).unwrap()).unwrap();
    let old = fs::read_to_string(blob_path(folder, manifest["files"]["sha256"].as_str().unwrap())).unwrap();
    manifest["files"] = put_bytes(folder, None, change(&old).as_bytes()).unwrap();
    fs::write(folder.join("library.json"), manifest.to_string()).unwrap();
}

#[test]
fn hostile_paths_are_refused_and_nothing_is_written() {
    let zero = sha256(b"");
    let good = format!("{}/x", "ab".repeat(8));
    let paths = [
        "../escaped",
        "/etc/passwd",
        "Performances/../../escaped",
        "Performances/x/../../../y",
        "Performances/a\\..\\b/c",
        "C:/x",
        "",
        ".restore/ready.json",
        // Inside the data folder, but nothing a restore may bring: code, records of trust or installs, keys in the open.
        "Plugins/clap/x@1/macos-arm64/x.clap",
        "Apps/a@1/app.json",
        "packages.json",
        "trust.json",
        "Keys/mine.key",
        "Settings/packages.json",
        "Settings/x/audio.json",
        "AssetLibraries/a/1/x",
        "Types/a/b.json",
        "Performances/loose.json",
        "AppData/file",
        "AppData/../x",
        "AppData/a b/x",
        "Items/../x/y",
        "assets/libraries.tsv",
        "assets/samples/other.osp",
        "assets/waveforms/x.owf",
        "assets/user/short/x",
        "Performances/x.oscairn/.hidden",
    ];
    for path in paths {
        let w = World::new();
        let folder = w.made(None);
        put_bytes(&folder, None, b"").unwrap();
        relist(&folder, |old| format!("{old}{zero} 0 {path}\n"));
        assert!(failed(w.stage(&folder, "desktop", true, None)).contains("a file no backup holds"), "{path}");
        assert!(describe(&w.at("b"), &folder, "desktop", None).is_err(), "{path}");
        assert_eq!(tree(&w.at("b")).len(), 0, "{path}");
        assert!(!w.0.join("escaped").exists());
    }
    for (line, why) in [
        (format!("{zero} 0 assets/user/{good}"), "not where its hash says"),
        (format!("{zero} 4194305 Settings/audio.json"), "too large"),
        (format!("{zero} 0 keep-it"), "no backup holds"),
        (format!("{zero} -1 recordings/a/b"), "no backup holds"),
        (format!("{zero} 0 recordings/a/b\n{zero} 0 recordings/a/b"), "damaged at"),
        ("XY 0 recordings/a/b".to_owned(), "damaged at"),
        ("one two".to_owned(), "damaged"),
        (format!("{zero} 18446744073709551615 recordings/a/b"), "not enough room"),
        // A file where another has a folder.
        (format!("{zero} 0 recordings/a/b\n{zero} 0 recordings/a/b/c"), "recordings"),
    ] {
        let w = World::new();
        let folder = w.made(None);
        put_bytes(&folder, None, b"").unwrap();
        relist(&folder, |_| format!("{line}\n"));
        let said = failed(w.stage(&folder, "desktop", true, None));
        assert!(said.contains(why), "{line}: {said}");
        assert_eq!(tree(&w.at("b")).len(), 0, "{line}");
    }
}

#[test]
fn a_damaged_backup_is_refused_whole_and_never_panics() {
    let w = World::new();
    let folder = w.made(Some(PASS));
    let whole = tree(&folder);
    let refused = |path: &str, bytes: Option<&[u8]>| {
        match bytes {
            Some(bytes) => fs::write(folder.join(path), bytes).unwrap(),
            None => fs::remove_file(folder.join(path)).unwrap(),
        }
        let result = w.stage(&folder, "desktop", true, None);
        fs::write(folder.join(path), &whole[path]).unwrap();
        assert!(tree(&w.at("b")).is_empty() || result.is_ok(), "{path}");
        let ok = result.is_ok();
        let _ = fs::remove_dir_all(w.at("b/.restore"));
        !ok
    };
    let secrets = serde_json::from_slice::<Value>(&whole["library.json"]).unwrap()["secrets"]["sha256"].as_str().unwrap().to_owned();
    for (path, bytes) in &whole {
        if path.ends_with(&secrets) {
            continue; // not read without the passphrase
        }
        let mut flipped = bytes.clone();
        let middle = flipped.len() / 2;
        flipped[middle] ^= 1;
        assert!(path == "library.json" || refused(path, Some(&flipped)), "{path} changed");
        assert!(refused(path, Some(&bytes[..bytes.len() - 1])), "{path} cut short");
        assert!(refused(path, None), "{path} missing");
    }
    for manifest in [
        "",
        "{}",
        "[]",
        "null",
        r#"{"format":"oscairn.package"}"#,
        r#"{"format":"oscairn.backup","version":2}"#,
        r#"{"format":"oscairn.backup","version":1}"#,
        r#"{"format":"oscairn.backup","version":1,"files":{"sha256":"../../x","size":3}}"#,
    ] {
        assert!(refused("library.json", Some(manifest.as_bytes())), "{manifest}");
    }
    let mut huge: Value = serde_json::from_slice(&whole["library.json"]).unwrap();
    huge["files"]["size"] = (MAX_LISTING + 1).into();
    fs::write(folder.join("library.json"), huge.to_string()).unwrap();
    assert!(failed(describe(&w.at("b"), &folder, "desktop", None)).contains("too large"), "a listing over its limit is not read");
    assert!(refused("library.json", Some("[".repeat(100_000).as_bytes())), "deep nesting");
    assert!(refused("library.json", Some(&vec![b' '; MAX_MANIFEST + 1])), "a manifest over its limit");
    // Any byte of the manifest and the listing changed: refused or read, never a panic.
    let manifest = &whole["library.json"];
    for at in 0..manifest.len() {
        for byte in *b"{\"9," {
            let mut changed = manifest.clone();
            changed[at] = byte;
            fs::write(folder.join("library.json"), changed).unwrap();
            let _ = describe(&w.at("b"), &folder, "desktop", None);
        }
    }
}

#[cfg(unix)]
#[test]
fn links_are_neither_followed_nor_restored() {
    let w = World::new();
    put(&w.0, "private.txt", "not the library's");
    std::os::unix::fs::symlink(w.0.join("private.txt"), w.at("a/Performances/Lead.oscairn/link.json")).unwrap();
    std::os::unix::fs::symlink(&w.0, w.at("a/recordings/all")).unwrap();
    let made = w.backup("a", &w.at("drive"), None).unwrap();
    let said = made["leftOut"].to_string();
    assert!(said.contains("Performances/Lead.oscairn/link.json") && said.contains("recordings/all"), "{said}");
    let folder = w.at("drive/Oscairn Backup");
    assert!(!tree(&folder).values().any(|b| b == b"not the library's"));
    let blob = blob_path(&folder, &sha256(b"1\n"));
    fs::remove_file(&blob).unwrap();
    put(&w.0, "tempo", "1\n");
    std::os::unix::fs::symlink(w.0.join("tempo"), &blob).unwrap();
    assert!(failed(w.stage(&folder, "desktop", true, None)).contains("not a file"));
}

#[test]
fn a_restore_cut_short_leaves_nothing_or_is_finished() {
    let w = World::new();
    let folder = w.made(Some(PASS));
    // Before its mark is written: the next start forgets it.
    w.stage(&folder, "desktop", true, Some(PASS)).unwrap();
    fs::remove_file(w.at("b/.restore/ready.json")).unwrap();
    assert!(apply::apply(&w.at("b"), None).is_none());
    assert_eq!(tree(&w.at("b")).len(), 0);
    // While it is moved into place: the next start moves the rest, whatever was moved already.
    let whole = {
        let w = World::new();
        w.restore(&w.made(Some(PASS)), true, Some(PASS));
        tree(&w.at("b")).into_keys().collect::<Vec<_>>()
    };
    for moved in ["Performances/Lead.oscairn", "AppOwners/com.example.gig", "Keys/mine.key", "keep-tempo"] {
        let _ = fs::remove_dir_all(w.at("b"));
        fs::create_dir_all(w.at("b")).unwrap();
        w.stage(&folder, "desktop", true, Some(PASS)).unwrap();
        let from = w.at("b/.restore/files").join(if moved == "keep-tempo" { "Settings/keep-tempo" } else { moved });
        fs::create_dir_all(w.at("b").join(moved).parent().unwrap()).unwrap();
        fs::rename(from, w.at("b").join(moved)).unwrap();
        assert_eq!(w.start().notes, Vec::<String>::new());
        assert_eq!(tree(&w.at("b")).into_keys().collect::<Vec<_>>(), whole, "{moved}");
    }
    // Asked to end.
    let progress = Progress::default();
    progress.cancel.store(true, Ordering::Relaxed);
    let _ = fs::remove_dir_all(w.at("b"));
    fs::create_dir_all(w.at("b")).unwrap();
    assert!(matches!(
        stage(&Restore { home: &w.at("b"), folder: &folder, profile: "desktop", settings: true, passphrase: None, keys: true }, &progress),
        Err(Error::Canceled)
    ));
    assert_eq!(tree(&w.at("b")).len(), 0);
    let request = Request { home: &w.at("a"), config: None, folder: &w.at("drive"), profile: "desktop", passphrase: None, encrypt: false };
    assert!(matches!(write(&request, &progress), Err(Error::Canceled)));
    assert!(matches!(write(&Request { folder: &folder, ..request }, &progress), Err(Error::Canceled)), "with nothing new to copy too");
    describe(&w.at("b"), &folder, "desktop", None).unwrap();
    assert_eq!(fs::read_dir(w.at("drive")).unwrap().count(), 1);
}

#[test]
fn a_file_here_that_is_damaged_is_left_alone() {
    let w = World::new();
    put(&w.at("b"), "trust.json", "not json");
    let applied = w.restore(&w.made(None), true, None);
    assert!(applied.notes.len() == 1 && applied.notes[0].contains("trust.json is damaged"), "{:?}", applied.notes);
    assert_eq!(fs::read(w.at("b/trust.json")).unwrap(), b"not json");
}

/// The requests both control layers pass on, one job at a time.
#[test]
fn jobs_run_one_at_a_time_and_say_how_they_ended() {
    let w = World::new();
    let ended = |job: Value| loop {
        let j = jobs::call(&w.at("b"), "backupJob", &job).unwrap();
        if j["state"] != "running" {
            break j;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    // (No configuration folder is named: config_home() is the environment's, so only `restore*` runs here.)
    let folder = w.made(Some(PASS));
    let named = |extra: Value| {
        let mut p = json!({"folder": folder.to_string_lossy(), "profile": "desktop"});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        p
    };
    let first = jobs::call(&w.at("b"), "restore", &named(json!({"settings": true, "passphrase": "not the passphrase"}))).unwrap();
    assert_eq!(jobs::call(&w.at("b"), "restoreRead", &named(json!({}))).unwrap_err()["reason"], "busy");
    let j = ended(first);
    assert_eq!((&j["state"], &j["reason"]), (&json!("failed"), &json!("passphrase")));
    let j = ended(jobs::call(&w.at("b"), "restoreRead", &named(json!({}))).unwrap());
    assert_eq!((&j["state"], &j["result"]["performances"], &j["result"]["secrets"]), (&json!("done"), &json!(1), &json!(true)));
    for (method, p, code) in [
        ("backup", json!({"folder": "drive", "profile": "x"}), -32602),
        ("backup", json!({"folder": w.at("gone").to_string_lossy(), "profile": "x"}), -32602),
        ("backup", named(json!({"passphrase": "short"})), -32602),
        ("backup", named(json!({"passphrase": 12345678})), -32602),
        ("restore", named(json!({})), -32602),
        ("backupJob", json!({"job": 999}), -32602),
        ("backupJob", json!({}), -32602),
        ("backup", named(json!({"encrypt": true})), -32602),
        ("backup", named(json!({"encrypt": 1, "passphrase": PASS})), -32602),
        ("restore", named(json!({"settings": true, "keys": "no"})), -32602),
        ("restorePackages", json!({"forget": 1}), -32602),
        ("other", named(json!({})), -32601),
    ] {
        assert_eq!(jobs::call(&w.at("b"), method, &p).unwrap_err()["code"], code, "{method} {p}");
    }
}

#[test]
fn an_encrypted_backup_says_it_needs_its_passphrase() {
    let w = World::new();
    let folder = w.encrypted();
    // (Not through `call`, which runs one job at a time for all the tests.)
    let said = |passphrase| match describe(&w.at("b"), &folder, "desktop", passphrase) {
        Err(e) => jobs::reason(&e),
        Ok(_) => "",
    };
    assert_eq!([said(None), said(Some("not the passphrase")), said(Some(PASS))], ["encrypted", "passphrase", ""]);
}

/// A drive from someone else: links where a backup writes must not lead it out of the backup.
#[cfg(unix)]
#[test]
fn a_backup_never_writes_through_a_link() {
    let w = World::new();
    let outside = w.at("outside");
    fs::create_dir_all(&outside).unwrap();
    let victim = outside.join("victim");
    fs::write(&victim, b"mine").unwrap();

    let linked = w.at("partial");
    let blob = blob_path(&linked, &sha256(&[7u8; 5000]));
    let from = w.at("from");
    fs::write(&from, [7u8; 5000]).unwrap();
    fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&victim, blob.with_file_name(".partial")).unwrap();
    let small = blob_path(&linked, &sha256(b"small"));
    fs::create_dir_all(small.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&victim, small.with_file_name(format!(".{}.tmp", sha256(b"small")))).unwrap();
    put_file(&linked, None, &from, &Progress::default(), &mut 0).unwrap();
    put_bytes(&linked, None, b"small").unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"mine");
    assert_eq!((fs::read(&blob).unwrap().len(), fs::read(&small).unwrap()), (5000, b"small".to_vec()));

    let folder = w.at("folder");
    fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("blobs")).unwrap();
    assert!(put_file(&folder, None, &from, &Progress::default(), &mut 0).is_err() && put_bytes(&folder, None, b"small").is_err());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1, "nothing written past the link");
}

/// RUSTSEC-2026-0650: serde_json before 1.0.157, with its `raw_value` feature on (any crate in the build can turn it on),
/// read documents nested as text in one another past the end of the stack.
#[test]
fn a_manifest_nested_past_the_stack_is_refused_not_a_crash() {
    let w = World::new();
    let folder = w.made(None);
    let deep = (0..200).fold("1".to_owned(), |inner, _| {
        let text = format!("{}{inner}{}", "[".repeat(120), "]".repeat(120)).replace('\\', "\\u005c").replace('"', "\\u0022");
        format!(r#"{{"$serde_json::private::RawValue":"{text}"}}"#)
    });
    assert!(deep.len() < MAX_MANIFEST, "{}", deep.len());
    fs::write(folder.join("library.json"), deep).unwrap();
    assert!(w.stage(&folder, "desktop", true, None).is_err());
    assert!(tree(&w.at("b")).is_empty());
}

/// Whether any file of `folder`, or its name, has these bytes.
fn shows(folder: &Path, bytes: &[u8]) -> bool {
    tree(folder).iter().any(|(path, held)| [path.as_bytes(), held].iter().any(|h| h.windows(bytes.len()).any(|x| x == bytes)))
}

#[test]
fn an_encrypted_backup_shows_nothing_and_comes_back_whole() {
    let w = World::new();
    let folder = w.encrypted();
    let lead = performance("lead", "Lead", 120);
    for secret in [SEED, "Lead", "Piano", "mine.key", "desktop", "RIFF a sample", "song", "Friend", PASS, &sha256(SAMPLE), &sha256(lead.as_bytes())] {
        assert!(!shows(&folder, secret.as_bytes()), "{secret}");
    }
    assert!(shows(&w.made(None), sha256(SAMPLE).as_bytes()), "one that is not encrypted does");
    // Without its passphrase it says only that it has one, and nothing is written.
    assert!(matches!(describe(&w.at("b"), &folder, "desktop", None), Err(Error::Encrypted)));
    assert!(matches!(describe(&w.at("b"), &folder, "desktop", Some("not the passphrase")), Err(Error::Passphrase)));
    assert!(matches!(w.stage(&folder, "desktop", true, None), Err(Error::Encrypted)));
    assert!(matches!(w.stage(&folder, "desktop", true, Some("not the passphrase")), Err(Error::Passphrase)));
    assert_eq!(tree(&w.at("b")).len(), 0);
    let d = describe(&w.at("b"), &folder, "desktop", Some(PASS)).unwrap();
    assert_eq!((&d["performances"], &d["secrets"], &d["packages"][0]["name"]), (&json!(1), &json!(true), &json!("Piano")));
    // The same as one that is not encrypted brings, the signing key with it.
    w.restore(&folder, true, Some(PASS));
    let plain = World::new();
    plain.restore(&plain.made(Some(PASS)), true, Some(PASS));
    let restored = |w: &World| {
        let mut t = tree(&w.at("b"));
        t.remove("assets/libraries.tsv"); // names its own folder
        t
    };
    assert!(restored(&w).contains_key("Keys/mine.key"));
    assert_eq!(restored(&w), restored(&plain));
    // The keys can stay out of it.
    let w = World::new();
    let request = Restore { home: &w.at("b"), folder: &w.encrypted(), profile: "desktop", settings: true, passphrase: Some(PASS), keys: false };
    assert_eq!(stage(&request, &Progress::default()).unwrap()["keys"], 0);
    w.start();
    assert!(w.at("b/keep-tempo").exists() && !w.at("b/Keys").exists());
}

#[test]
fn an_encrypted_backup_is_brought_up_to_date_only_encrypted_and_by_its_passphrase() {
    let w = World::new();
    let folder = w.encrypted();
    assert_eq!(w.written("a", &folder, Some(PASS), true).unwrap()["written"], 0, "what it holds is known without a plain hash");
    put(&w.at("a"), "Performances/New.oscairn/performance.json", "0123456789");
    let before = tree(&folder);
    assert!(failed(w.backup("a", &folder, None)).contains("is encrypted"));
    assert!(failed(w.backup("a", &folder, Some(PASS))).contains("is encrypted"), "the keys' passphrase alone encrypts only them");
    assert!(matches!(w.written("a", &folder, Some("another passphrase"), true), Err(Error::Passphrase)));
    assert_eq!(tree(&folder), before, "nothing of it changed");
    assert_eq!(w.written("a", &folder, Some(PASS), true).unwrap()["written"], 10);
    assert_eq!(describe(&w.at("b"), &folder, "desktop", Some(PASS)).unwrap()["performances"], 2);
    let blobs = tree(&folder).len();
    fs::remove_dir_all(w.at("a/recordings")).unwrap();
    w.written("a", &folder, Some(PASS), true).unwrap();
    assert_eq!(tree(&folder).len(), blobs - 1, "the deleted take's blob is gone, and no earlier manifest stays");
    // One in the open becomes an encrypted one, with nothing in the open left in it.
    let plain = w.made(None);
    assert!(shows(&plain, b"RIFF a sample"));
    w.written("a", &plain, Some(PASS), true).unwrap();
    assert!(!shows(&plain, b"RIFF a sample") && !shows(&plain, sha256(SAMPLE).as_bytes()));
    w.stage(&plain, "desktop", true, Some(PASS)).unwrap();
    assert_eq!(fs::read_dir(w.at("drive")).unwrap().count(), 2);
}

#[test]
fn sealed_blobs_open_only_whole_in_order_and_as_the_file_they_are() {
    const CHUNK: usize = 1 << 16;
    let w = World::new();
    let key = Key::random().unwrap();
    let file = w.at("blob");
    let seal = |bytes: &[u8]| {
        let (mut sealer, mut out) = (key.sealer(&sha256(bytes)), Vec::new());
        for part in bytes.chunks(1000) {
            sealer.write(part, &mut out).unwrap(); // pieces that do not end where chunks do
        }
        sealer.finish(&mut out).unwrap();
        out
    };
    let open = |sealed: &[u8], sha: &str, size: usize| {
        fs::write(&file, sealed).unwrap();
        let mut out = Vec::new();
        key.open(&file, sha, size as u64, |d| {
            out.extend_from_slice(d);
            Ok(())
        })
        .ok()
        .map(|()| out)
    };
    for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 2 * CHUNK + 5] {
        let bytes: Vec<u8> = (0..size).map(|i| (i / 7) as u8).collect();
        let (sealed, sha) = (seal(&bytes), sha256(&bytes));
        assert_eq!(sealed.len() as u64, sealed::sealed_size(size as u64), "{size}");
        assert_eq!(open(&sealed, &sha, size), Some(bytes.clone()), "{size}");
        for at in [0, sealed.len() / 2, sealed.len() - 1] {
            let mut changed = sealed.clone();
            changed[at] ^= 1;
            assert_eq!(open(&changed, &sha, size), None, "{size}: byte {at}");
        }
        assert_eq!(open(&sealed[..sealed.len() - 1], &sha, size), None, "{size}: cut");
        assert_eq!(open(&[&sealed[..], &[0]].concat(), &sha, size), None, "{size}: longer");
        assert_eq!(open(&sealed, &sha256(b"other"), size), None, "{size}: another file's");
        assert_eq!(open(&sealed, &sha, size + 1), None, "{size}: another size");
    }
    let bytes: Vec<u8> = (0..3 * CHUNK).map(|i| (i / CHUNK) as u8).collect();
    let (sealed, sha) = (seal(&bytes), sha256(&bytes));
    let chunks: Vec<&[u8]> = sealed.chunks(CHUNK + 16).collect();
    assert_eq!(open(&[chunks[1], chunks[0], chunks[2]].concat(), &sha, 3 * CHUNK), None, "out of order");
    assert_eq!(open(&[chunks[0], chunks[1]].concat(), &sha, 2 * CHUNK), None, "without its last");
    assert_eq!(open(&[], &sha256(b""), usize::MAX), None);
}

// The bytes docs/library-archive.md, "Encrypted", gives, made here from its words.
#[test]
fn a_sealed_blob_is_as_the_format_says() {
    use chacha20poly1305::aead::{Aead, KeyInit};
    let bytes = vec![7u8; (1 << 16) + 3];
    let sha = sha256(&bytes);
    let of = |label: &str| Sha256::digest([&crate::signing::unhex::<32>(SEED).unwrap()[..], label.as_bytes(), sha.as_bytes()].concat());
    let cipher = chacha20poly1305::XChaCha20Poly1305::new(&of("blob"));
    let (mut first, mut last) = ([0u8; 24], [0u8; 24]);
    (first[0], last[0], last[8]) = (0, 1, 1);
    let expected = [cipher.encrypt(&first.into(), &bytes[..1 << 16]).unwrap(), cipher.encrypt(&last.into(), &bytes[1 << 16..]).unwrap()].concat();
    let key = Key::from_hex(SEED).unwrap();
    let (mut sealer, mut out) = (key.sealer(&sha), Vec::new());
    sealer.write(&bytes, &mut out).unwrap();
    sealer.finish(&mut out).unwrap();
    assert!(out == expected);
    assert_eq!(key.name(&sha), crate::hex(&of("name")));
}

#[test]
fn a_damaged_or_hostile_encrypted_backup_is_refused_and_never_panics() {
    let w = World::new();
    let folder = w.encrypted();
    let whole = tree(&folder);
    let refused = |path: &str, bytes: &[u8]| {
        fs::write(folder.join(path), bytes).unwrap();
        let ok = w.stage(&folder, "desktop", true, Some(PASS)).is_ok();
        fs::write(folder.join(path), &whole[path]).unwrap();
        assert!(ok || tree(&w.at("b")).is_empty(), "{path}");
        !ok
    };
    // (One damage each: every try derives the passphrase's key. `sealed_blobs_open_only_whole...` has all of them.)
    for (n, (path, bytes)) in whole.iter().filter(|(p, _)| *p != "library.json").enumerate() {
        let mut damaged = bytes.clone();
        match n % 3 {
            0 => damaged[bytes.len() / 2] ^= 1,
            1 => damaged.truncate(bytes.len() - 1),
            _ => damaged.clear(),
        }
        assert!(refused(path, &damaged), "{path}");
    }
    for sealed in ["null", "3", "{}", r#"{"sha256":"../../x","size":3}"#, r#"{"sha256":"x","size":99999999999}"#] {
        assert!(refused("library.json", format!(r#"{{"format":"oscairn.backup","version":1,"sealed":{sealed}}}"#).as_bytes()), "{sealed}");
    }
    // Made by someone who gives its passphrase away: what is inside is trusted no more than a plain one's.
    let (key, listing) = (Key::random().unwrap(), format!("{} 0 ../escaped\n", sha256(b"")));
    let files = put_bytes(&folder, Some(&key), listing.as_bytes()).unwrap();
    for (contents, why) in [
        (json!({"key": key.hex(), "manifest": {"files": files}}), "a file no backup holds"),
        (json!({"key": key.hex(), "manifest": {"files": {"sha256": files["sha256"], "size": MAX_LISTING + 1}}}), "too large"),
        (json!({"key": key.hex(), "manifest": 3}), "missing or too large"),
        (json!({"key": key.hex()}), "manifest is damaged"),
        (json!({"key": "short", "manifest": {"files": files}}), "manifest is damaged"),
        (json!([]), "manifest is damaged"),
    ] {
        let sealed = put_bytes(&folder, None, &secrets::seal(PASS, contents.to_string().into_bytes()).unwrap()).unwrap();
        fs::write(folder.join("library.json"), json!({"format": FORMAT, "version": 1, "sealed": sealed}).to_string()).unwrap();
        let said = failed(w.stage(&folder, "desktop", true, Some(PASS)));
        assert!(said.contains(why), "{contents}: {said}");
        assert_eq!(tree(&w.at("b")).len(), 0);
    }
}

#[test]
fn the_packages_a_backup_names_are_wanted_until_they_are_here_or_forgotten() {
    let w = World::new();
    let b = w.at("b");
    let recorded = |ids: &[&str]| {
        let packages: Vec<Value> = ids.iter().map(|id| json!({"id": id, "name": id, "version": "1.2", "repository": "https://example.org/r"})).collect();
        json!({"format": "oscairn.packages", "version": 2, "packages": packages}).to_string()
    };
    let ids = |v: Value| list(&v, "packages").map(|p| text(p, "id")).collect::<Vec<_>>();
    assert_eq!(wanted(&b, false).unwrap(), json!({"packages": []}), "nothing restored");
    put(&w.at("a"), "packages.json", recorded(&["here", "one", "two"]));
    put(&b, "packages.json", recorded(&["here"]));
    let folder = w.made(None);
    w.stage(&folder, "desktop", false, None).unwrap();
    assert!(ids(wanted(&b, false).unwrap()).is_empty(), "not before the restore is in place");
    w.start();
    let first = wanted(&b, false).unwrap();
    assert_eq!(first["packages"][0], json!({"id": "one", "name": "one", "version": "1.2", "repository": "https://example.org/r"}));
    assert_eq!(ids(first), ["one", "two"]);
    put(&b, "packages.json", recorded(&["here", "one"]));
    assert_eq!(ids(wanted(&b, false).unwrap()), ["two"]);
    put(&b, "packages.json", recorded(&["here"]));
    assert_eq!(ids(wanted(&b, false).unwrap()), ["two"], "one installed and removed again is not asked for again");
    assert!(ids(wanted(&b, true).unwrap()).is_empty() && !b.join(WANTED).exists());
    // Nor is the list one of the things a backup has to say it left out.
    w.restore(&folder, false, None);
    assert!(b.join(WANTED).exists());
    assert!(!w.backup("b", &w.at("drive"), None).unwrap()["leftOut"].to_string().contains(WANTED));

    // What is in it is a stranger's.
    let long = "x".repeat(5000);
    let many: Vec<Value> = (0..400).map(|i| json!({"id": format!("p{i}")})).collect();
    for (named, expected) in [
        (json!([{"id": "../up"}, {"id": 3}, 4, null, {"id": "good", "name": "a\nb", "version": 1, "repository": long}, {"id": "good"}]), 1),
        (json!(many), 300),
        (json!({"id": "x"}), 0),
    ] {
        put(&b, WANTED, json!({"packages": named}).to_string());
        let got = wanted(&b, false).unwrap();
        assert_eq!(list(&got, "packages").count(), expected, "{named}");
        if expected == 1 {
            assert_eq!(got["packages"][0], json!({"id": "good", "name": "ab", "version": "", "repository": ""}));
        }
    }
    put(&b, WANTED, "not json");
    assert!(ids(wanted(&b, false).unwrap()).is_empty());
}

#[test]
fn runtime_folder_is_not_reported_as_left_out() {
    let w = World::new();
    put(&w.at("a"), "runtime/app-audio-0.ring", "transient");
    let left_out = w.backup("a", &w.at("drive"), None).unwrap()["leftOut"].to_string();
    assert!(!left_out.contains("runtime"), "unexpected leftOut: {left_out}");
}
