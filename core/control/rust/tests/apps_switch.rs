//! Issue 360 in the Rust Session: what goes so that a Performance fits beside the open one, apps_kept.cpp's switches. The
//! open one's silent plugins first, then apps nothing keeps, the least recently used first; a reserved or locked app never,
//! and a switch they leave no room for is refused, naming them. The memory fixture stands in for plugins (1 MiB and its
//! gain times 16 MiB): A two at .5 (18 MiB), P three (27 MiB), M two at .9 (30.8 MiB), C four at .9 (61.6 MiB).
#![allow(clippy::unwrap_used, clippy::panic)]
use oscairn_control::session::{AppMemory, Budget};
use oscairn_control::Session;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Bench {
    s: Session,
    told: Arc<Mutex<Vec<String>>>,
}

impl Bench {
    /// A 110 MiB device: 20 for the system and a margin of 5, so the share is 85 less what the apps hold; `first` open.
    fn new(first: &str, apps: &[(&str, u64)]) -> Bench {
        let mut s = Session::new(48000.0, 64).unwrap();
        // A Performance loads only builds installed or given to this Session.
        let n = s.add("given", &std::env::var("OSCAIRN_TEST_MEMORY").unwrap(), "org.kick.test.memory").unwrap();
        s.remove(n, false).unwrap();
        s.commit().unwrap();
        s.set_budget(budget(0.9)).unwrap();
        s.load_performance(first, false).unwrap();
        assert!(s.session_status().failures.is_empty(), "the plugins themselves, no stand-ins");
        for &(app, mib) in apps {
            assert!(s.launch_app(AppMemory { app: app.into(), reserve: mib * MIB, ..Default::default() }, false).unwrap().admitted, "{app} launches");
        }
        let told = Arc::new(Mutex::new(Vec::new()));
        let hears = told.clone();
        s.on_app_let_go(Some(Box::new(move |app| hears.lock().unwrap().push(app.to_owned()))));
        Bench { s, told }
    }
    fn told(&self) -> Vec<String> {
        self.told.lock().unwrap().clone()
    }
    fn running(&self) -> Vec<String> {
        self.s.memory_state().running.into_iter().map(|a| a.app).collect()
    }
    /// The open Performance's nodes, without those still ringing out of the last.
    fn open(&self) -> usize {
        self.s.graph().nodes().count() - self.s.leaving().len()
    }
    fn load(&mut self, directory: &str) {
        self.s.load_performance(directory, false).unwrap();
    }
    /// Three seconds of nothing, so the open Performance's plugins count as silent.
    fn silence(&mut self) {
        let mut audio = self.s.take_audio().unwrap();
        let (mut left, mut right) = ([0f32; 64], [0f32; 64]);
        for _ in 0..2400 {
            self.s.service().unwrap();
            audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64);
        }
    }
}

fn budget(cpu: f64) -> Budget {
    Budget { cpu, device: 110 * MIB, system: 20 * MIB, margin: 5 * MIB, available: 10 * MIB, app_cap: 60 * MIB, ..Default::default() }
}

fn save(root: &Path, plugin: &str, name: &str, count: usize, gain: f64) -> String {
    let mut s = Session::new(48000.0, 64).unwrap();
    for i in 0..count {
        let n = s.add(&format!("{name}{i}"), plugin, "org.kick.test.memory").unwrap();
        s.set_parameter(n, 7, gain).unwrap();
    }
    s.commit().unwrap();
    for _ in 0..4 {
        s.service().unwrap();
    }
    let at = root.join(name).to_string_lossy().into_owned();
    s.save_performance(&at).unwrap();
    at
}

/// The system's available memory, as OSCAIRN_MEMINFO says it (set by rename, so a read never sees half a file).
fn available(root: &Path, mib: u64) {
    std::fs::write(root.join("meminfo.new"), format!("MemAvailable: {} kB\n", mib << 10)).unwrap();
    std::fs::rename(root.join("meminfo.new"), root.join("meminfo")).unwrap();
}

// One test: the environment is the process's.
#[test]
fn a_switch_makes_its_room_in_order() {
    let Some(plugin) = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_MEMORY not set: skipped");
        return;
    };
    let folder = Folder(std::env::temp_dir().join(format!("oscairn-apps-kept-{}", std::process::id())));
    let root = folder.0.as_path();
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", root.join("home")); // never the user's own data folder
    std::env::set_var("OSCAIRN_MEMINFO", root.join("meminfo"));
    available(root, 500);
    let (a, p) = (save(root, &plugin, "a", 2, 0.5), save(root, &plugin, "p", 3, 0.5));
    let (m, c) = (save(root, &plugin, "m", 2, 0.9), save(root, &plugin, "c", 4, 0.9));
    let digest = oscairn_package::write::bundle_digest(Path::new(&plugin)).unwrap();
    let measured: Vec<String> = [0.5, 0.9]
        .map(|gain| MIB + (gain * (16 * MIB) as f64) as u64)
        .map(|n| format!(r#""org.kick.test.memory@1 {digest}#{n}":{{"cpu":0.001,"rest":0.001,"voice":0,"voices":0,"memory":{n}}}"#))
        .into();
    std::fs::write(root.join("home/measurements.json"), format!(r#"{{"version":6,"plugins":{{{}}}}}"#, measured.join(","))).unwrap();
    let kept = |b: &mut Bench, app: &str, lock: bool| {
        if lock { b.s.lock_app(app, true) } else { b.s.reserve_app(app, "playing") }.unwrap();
    };

    // C beside 40 MiB of apps has 45: the app nothing keeps goes, the reserved or locked one stays, and the notice says so.
    for lock in [false, true] {
        let mut b = Bench::new(&a, &[("free", 30), ("keep", 10)]);
        kept(&mut b, "keep", lock);
        b.load(&c);
        assert_eq!((b.told(), b.running()), (vec!["free".into()], vec!["keep".into()]), "locked: {lock}");
        assert_eq!(b.open(), 4, "the new Performance opened");
        assert!(b.s.session_status().notices.contains(&"free let go to make room for this Performance".into()));
    }

    // Kept apps leave no room even with A gone: refused, naming them, before anything is let go. A stays.
    for lock in [false, true] {
        let mut b = Bench::new(&a, &[("small", 5), ("keep", 20), ("big", 20)]);
        kept(&mut b, "keep", lock);
        kept(&mut b, "big", lock);
        let why = b.s.load_performance(&c, false).unwrap_err();
        let how = if lock { "locked" } else { "playing" };
        assert_eq!(
            why,
            format!("Performance: this Performance was not opened and the last one stays: it needs 61 MiB of memory, and keep ({how}, 20 MiB), big ({how}, 20 MiB) hold what it would need, with the last Performance gone too")
        );
        assert_eq!((b.told().len(), b.running().len(), b.open()), (0, 3, 2));
    }

    // M fits beside the apps, not beside P's 27 MiB as well. P silent: its plugins make the room, no app goes, and only as
    // many as M needs: M takes two of its three over, and the third stays where 45 MiB are left (two gone are enough) and
    // goes where 35 are. P not silent: the app goes, and P rings out whole.
    for (silent, free, left) in [(true, 30, 1), (true, 40, 0), (false, 30, 3)] {
        let mut b = Bench::new(&p, &[("free", free), ("keep", 10)]);
        if silent {
            b.silence();
        }
        b.load(&m);
        assert_eq!((b.told().len(), b.s.leaving().len()), (usize::from(!silent), left), "silent: {silent}, free: {free}");
    }

    // Room enough: nothing goes, silent or not.
    {
        let mut b = Bench::new(&a, &[("free", 10)]);
        b.load(&m);
        assert_eq!((b.told().len(), b.s.leaving().len()), (0, 2));
    }

    // The least recently used first and only as many as needed: started first, unless it was in front since.
    for fronted in [false, true] {
        let mut b = Bench::new(&a, &[("old", 10), ("big", 30), ("keep", 5)]);
        kept(&mut b, "keep", false);
        if fronted {
            b.s.app_front("old");
        }
        b.load(&m);
        assert_eq!(b.told(), [if fronted { "big" } else { "old" }]);
    }

    // The same Performance again while it sounds: it keeps its instances, which cost nothing twice.
    {
        let mut b = Bench::new(&a, &[("free", 30), ("keep", 10)]);
        b.load(&a);
        assert_eq!((b.told().len(), b.s.engine_timing(false).open.kept), (0, 2));
    }

    // A switch the CPU refuses lets no app go.
    {
        let mut b = Bench::new(&a, &[("free", 30), ("keep", 10)]);
        b.s.set_budget(budget(0.0001)).unwrap();
        let why = b.s.load_performance(&c, false).unwrap_err();
        assert!(why.contains("audio time"), "{why}");
        assert_eq!((b.told().len(), b.running().len(), b.open()), (0, 2, 2));
    }

    // It waits for a let-go app to end only while the device's memory would go below its floor, and says so.
    for low in [false, true] {
        let mut b = Bench::new(&a, &[("free", 30), ("keep", 10)]);
        kept(&mut b, "keep", false);
        available(root, if low { 5 } else { 500 });
        let ended = std::thread::spawn({
            let root = root.to_path_buf();
            move || {
                std::thread::sleep(Duration::from_millis(700));
                available(&root, 500);
            }
        });
        let began = Instant::now();
        b.load(&c);
        let took = began.elapsed();
        ended.join().unwrap();
        assert_eq!(b.told(), ["free"]);
        let said = b.s.session_status().notices.iter().any(|n| n.contains("waited"));
        assert_eq!(said, low, "{took:?}");
        assert!(!low || (Duration::from_millis(500)..Duration::from_secs(5)).contains(&took), "{took:?}");
    }
}
