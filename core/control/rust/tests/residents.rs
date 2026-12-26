// SPDX-License-Identifier: AGPL-3.0-or-later
//! control-residents-workers (performance_switch.cpp, OSCAIRN_SWITCH_RESIDENTS) on the Rust Session: instances kept warm
//! cost nothing but memory, and give it back (RFC 0045). An instrument and four of another kept warm while a third
//! Performance plays, paced as a device's callback: their workers use next to no CPU, and memory.release lets go of them
//! alone. And on their own: one whose build was replaced on disk, and as many as the budget's floor of available
//! memory asks, also before a load. The four are plain instruments, not the C++'s Samplers, whose samples need the host's
//! asset store.
//! Its own test binary: the environment and the placement policy are the process's.
use oscairn_control::session::{Budget, ChainPlace, PartInput, Session, SessionAudio};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const FRAMES: u32 = 128;
const RATE: f64 = 48000.0;

fn blocks(s: &mut Session, audio: &mut SessionAudio, n: u32) -> Result<(), String> {
    let (mut left, mut right) = ([0f32; FRAMES as usize], [0f32; FRAMES as usize]);
    for _ in 0..n {
        s.service()?;
        audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], FRAMES);
    }
    Ok(())
}
/// Until the last Performance rang out, then past the three seconds of silence a plugin is free after.
fn quiet(s: &mut Session, audio: &mut SessionAudio) -> Result<(), String> {
    for _ in 0..(RATE * 31.0) as u32 / FRAMES {
        if s.leaving().is_empty() {
            break;
        }
        blocks(s, audio, 1)?;
    }
    blocks(s, audio, (RATE * 3.2) as u32 / FRAMES)
}

/// A Performance of one part for each of `chains`: plugins by path and ID.
fn save(file: &str, chains: &[&[(&str, &str)]]) -> Result<(), String> {
    let mut s = Session::new(RATE, FRAMES)?;
    let mut audio = s.take_audio().ok_or("no audio half")?;
    for (i, chain) in chains.iter().enumerate() {
        let part = s.add_part(&format!("Part {i}"), PartInput::default(), None)?;
        for (at, (path, id)) in (0..).zip(*chain) {
            let n = s.add(&format!("plugin {i}-{at}"), path, id)?;
            s.insert_into_part(part, at, n, ChainPlace::default())?;
        }
        s.commit()?;
    }
    blocks(&mut s, &mut audio, 2)?;
    s.save_performance(file)
}

/// The instances in use or kept warm, by plugin.
fn instances(s: &mut Session, in_use: bool) -> BTreeMap<String, usize> {
    let mut n = BTreeMap::new();
    for i in s.engine_timing(false).instances.into_iter().filter(|i| i.in_use == in_use) {
        *n.entry(i.plugin).or_default() += 1;
    }
    n
}
/// This process's plugin workers.
fn workers() -> Result<BTreeSet<i32>, String> {
    Ok(oscairn_engine_core::worker_pids().into_iter().filter_map(|p| p.try_into().ok()).collect())
}

/// A process's CPU time so far, in seconds.
#[cfg(target_os = "macos")]
#[allow(unsafe_code, deprecated)] // proc_pidinfo, as sys.rs reads a worker's memory; libc deprecates its mach calls
fn cpu(pid: i32) -> Option<f64> {
    // SAFETY: plain data, filled below.
    let (mut info, mut base) = unsafe { (std::mem::zeroed::<libc::proc_taskinfo>(), std::mem::zeroed::<libc::mach_timebase_info>()) };
    let size = std::mem::size_of_val(&info) as i32;
    // SAFETY: each writes at most the structure it is given.
    let read = unsafe {
        libc::mach_timebase_info(&mut base);
        libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, std::ptr::from_mut(&mut info).cast(), size)
    };
    (read == size).then(|| (info.pti_total_user + info.pti_total_system) as f64 * f64::from(base.numer) / f64::from(base.denom) / 1e9)
}
#[cfg(all(unix, not(target_os = "macos")))]
fn cpu(pid: i32) -> Option<f64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(11); // utime and stime, in Linux's ticks of 10 ms
    let (user, system): (u64, u64) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
    Some((user + system) as f64 / 100.0)
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|p| !p.is_empty())
}
static ALONE: Mutex<()> = Mutex::new(()); // the environment, the placement policy and the workers are the process's

/// The plugins, and Performances of one instrument, of four of another, and of two plugins more, a worker for each
/// instance; none without the fixtures.
struct Saved {
    home: PathBuf,
    fixture: String,
    folders: Vec<PathBuf>,
    one: String,
    four: String,
    playing: String,
}
impl Drop for Saved {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}
fn saved() -> Result<Option<Saved>, String> {
    let (Some(synth), Some(delay), Some(fixture), Some(worker)) =
        (var("OSCAIRN_TEST_PLUGIN"), var("OSCAIRN_TEST_EFFECT"), var("OSCAIRN_TEST_MEMORY"), var("OSCAIRN_VERSIONS_WORKER"))
    else {
        eprintln!("OSCAIRN_TEST_PLUGIN, _EFFECT, _MEMORY or OSCAIRN_VERSIONS_WORKER not set: skipped");
        return Ok(None);
    };
    let home = std::env::temp_dir().join(format!("oscairn-residents-{}", std::process::id()));
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_DATA_HOME", home.join("data")); // never the user's own data folder
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    let mut policy = oscairn_engine_core::placement_policy();
    (policy.worker, policy.hosts) = (worker, 0); // a worker for each instance
    oscairn_engine_core::set_placement_policy(policy);

    let file = |name: &str| home.join(name).to_string_lossy().into_owned();
    let (one, four, playing) = (file("one"), file("four"), file("playing"));
    save(&one, &[&[(&fixture, "org.kick.test.midi")]])?;
    save(&four, &[&[(fixture.as_str(), "org.kick.test.synth")][..]; 4])?;
    save(&playing, &[&[(&synth, ""), (&delay, "")]])?;

    // Plugins load only from installed builds: the test's, as bundled ones.
    let folders: BTreeSet<PathBuf> = [&synth, &delay, &fixture].iter().filter_map(|p| Path::new(p).parent().map(PathBuf::from)).collect();
    Ok(Some(Saved { home, fixture, folders: folders.into_iter().collect(), one, four, playing }))
}
/// A Session playing the third Performance, with the first two's instruments (`one`'s, then four) kept warm.
fn warmed(saved: &Saved, one: &str) -> Result<(Session, SessionAudio), String> {
    let mut s = Session::new(RATE, FRAMES)?;
    let mut audio = s.take_audio().ok_or("no audio half")?;
    s.set_bundled_plugins(saved.folders.clone());
    for performance in [one, &saved.four, &saved.playing] {
        s.load_performance(performance, false)?;
        quiet(&mut s, &mut audio)?;
    }
    let five = BTreeMap::from([(ONE.to_owned(), 1), (FOUR.to_owned(), 4)]);
    assert_eq!(instances(&mut s, false), five, "the first two Performances' instruments kept warm");
    Ok((s, audio))
}
const ONE: &str = "org.kick.test.midi";
const FOUR: &str = "org.kick.test.synth";

#[test]
#[cfg(unix)] // a worker's CPU time, from /proc or proc_pidinfo
fn instances_kept_warm_cost_no_cpu_and_are_released() -> Result<(), String> {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(saved) = saved()? else { return Ok(()) };
    let (mut s, mut audio) = warmed(&saved, &saved.one)?;
    let warm = instances(&mut s, false);
    let used = instances(&mut s, true);
    oscairn_engine_core::drop_spare_workers();
    let in_use: BTreeSet<i32> = s.graph().nodes().flat_map(|(_, n)| n.host.workers()).filter_map(|w| w.worker_pid().try_into().ok()).collect();
    let kept: Vec<i32> = workers()?.difference(&in_use).copied().collect();
    assert_eq!(kept.len(), 5, "five workers kept warm, beside {in_use:?}");

    let mut paced = |s: &mut Session, seconds: f64| -> Result<(), String> {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            blocks(s, &mut audio, 1)?;
            std::thread::sleep(Duration::from_micros(2667));
        }
        Ok(())
    };
    // Past their last request.
    paced(&mut s, 0.5)?;

    // 0.3% of a core, 0.5% on a CI runner. Other load on the machine only adds CPU time to a worker, never takes any away:
    // the least of up to three windows is its own.
    let limit = if var("CI").is_some() { 0.030 } else { 0.018 };
    let mut most = f64::MAX;
    for _ in 0..3 {
        let times = || kept.iter().map(|&pid| cpu(pid).ok_or(format!("no CPU time of worker {pid}"))).collect::<Result<Vec<_>, _>>();
        let before = times()?;
        paced(&mut s, 6.0)?;
        most = most.min(times()?.iter().zip(&before).map(|(now, then)| now - then).fold(0.0, f64::max));
        if most <= limit {
            break;
        }
    }
    println!("the busiest of {} workers kept warm used {:.1} ms of CPU in 6 s", kept.len(), most * 1e3);
    assert!(most <= limit, "a worker kept warm costs next to no CPU: {:.1} ms in 6 s, against {:.0}", most * 1e3, limit * 1e3);
    assert_eq!(instances(&mut s, false), warm, "all still kept warm");

    let released = s.release_residents();
    assert_eq!(released.instances, 5, "memory.release lets go of every instance kept warm");
    assert!(released.bytes > 0, "and says what they held");
    assert!(instances(&mut s, false).is_empty(), "none left");
    assert_eq!(instances(&mut s, true), used, "none in use let go");
    let deadline = Instant::now() + Duration::from_secs(10);
    while workers()?.iter().any(|pid| kept.contains(pid)) {
        assert!(Instant::now() < deadline, "their workers end");
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

const GIB: u64 = 1 << 30;
/// The system's available memory, as the Session reads it.
fn available(saved: &Saved, kb: u64) -> Result<(), String> {
    let file = saved.home.join("meminfo");
    std::fs::write(&file, format!("MemTotal:       8000000 kB\nMemFree:         100000 kB\nMemAvailable:   {kb} kB\n")).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_MEMINFO", file);
    Ok(())
}
/// Blocks at a callback's pace until `n` are kept warm, for at most `seconds`; how many are.
fn until_warm(s: &mut Session, audio: &mut SessionAudio, seconds: f64, n: usize) -> Result<usize, String> {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    loop {
        let warm = instances(s, false).values().sum();
        if warm == n || Instant::now() > end {
            return Ok(warm);
        }
        blocks(s, audio, 1)?;
        std::thread::sleep(Duration::from_micros(2667));
    }
}

#[test]
fn instances_kept_warm_go_when_replaced_or_when_memory_is_short() -> Result<(), String> {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(mut saved) = saved()? else { return Ok(()) };
    std::env::remove_var("OSCAIRN_MEMINFO");
    // The first's instrument from a build of its own, which a library install replaces.
    let own = saved.home.join("own");
    std::fs::create_dir_all(&own).map_err(|e| e.to_string())?;
    let own = own.canonicalize().map_err(|e| e.to_string())?;
    let build = own.join(Path::new(&saved.fixture).file_name().ok_or("a fixture's name")?);
    if Path::new(&saved.fixture).is_dir() { // a bundle (macOS)
        let copied = Command::new("cp").arg("-R").arg(&saved.fixture).arg(&own).status().map_err(|e| e.to_string())?;
        assert!(copied.success(), "the fixture is copied");
    } else {
        std::fs::copy(&saved.fixture, &build).map_err(|e| e.to_string())?;
    }
    saved.folders.push(own);
    let replaced = saved.home.join("replaced").to_string_lossy().into_owned();
    save(&replaced, &[&[(&build.to_string_lossy(), ONE)]])?;
    let (mut s, mut audio) = warmed(&saved, &replaced)?;
    let mut binary = build.clone(); // a bundle's binary (macOS), else the file
    if build.is_dir() {
        let inside = std::fs::read_dir(build.join("Contents/MacOS")).map_err(|e| e.to_string())?.next().ok_or("a bundle's binary")?;
        binary = inside.map_err(|e| e.to_string())?.path();
    }
    let mut file = std::fs::OpenOptions::new().append(true).open(&binary).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut file, b"a new build").map_err(|e| e.to_string())?;
    drop(file);
    until_warm(&mut s, &mut audio, 5.0, 4)?;
    assert_eq!(instances(&mut s, false), BTreeMap::from([(FOUR.to_owned(), 4)]), "a replaced build's instance goes, the others stay");

    // 1 KiB short of the floor: one kept warm goes, none in use. Above it nothing more goes.
    let used = instances(&mut s, true);
    available(&saved, (GIB >> 10) - 1)?;
    s.set_budget(Budget { cpu: 64.0, available: GIB, ..Budget::default() })?;
    until_warm(&mut s, &mut audio, 5.0, 3)?;
    assert_eq!((instances(&mut s, false), instances(&mut s, true)), (BTreeMap::from([(FOUR.to_owned(), 3)]), used), "one let go for the floor");
    let state = s.memory_state();
    assert_eq!((state.available, state.system_available), (GIB, GIB - 1024), "memory.state gives the floor and what is available");
    available(&saved, (4 * GIB) >> 10)?;
    assert_eq!(until_warm(&mut s, &mut audio, 3.5, 0)?, 3, "above the floor the rest stay");
    drop((audio, s));

    // About to load with too little available: the instrument it does not use goes first, those it may take are taken.
    std::env::remove_var("OSCAIRN_MEMINFO");
    let (mut s, _audio) = warmed(&saved, &saved.one)?;
    available(&saved, (GIB >> 10) - 1)?;
    s.set_budget(Budget { cpu: 64.0, available: GIB, ..Budget::default() })?;
    s.load_performance(&saved.four, false)?;
    let open = s.engine_timing(false).open;
    assert_eq!((open.loaded, open.reused), (0, 4), "the four kept warm are taken over");
    assert!(instances(&mut s, false).is_empty(), "the instrument let go before the load: {:?}", instances(&mut s, false));
    std::env::remove_var("OSCAIRN_MEMINFO");
    Ok(())
}

/// Issue 901: a Performance is prepared ahead only where its new instances leave the floor of memory the system really has,
/// the kernel's CMA reserve not counted.
#[test]
fn nothing_is_prepared_ahead_into_memory_the_system_does_not_have() -> Result<(), String> {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(saved) = saved()? else { return Ok(()) };
    let mut s = Session::new(RATE, FRAMES)?;
    s.set_bundled_plugins(saved.folders.clone());
    s.set_budget(Budget { cpu: 64.0, available: GIB, ..Budget::default() })?;
    let file = saved.home.join("meminfo");
    std::env::set_var("OSCAIRN_MEMINFO", &file);
    let kb = (4 * GIB) >> 10;
    std::fs::write(&file, format!("MemAvailable: {kb} kB\nCmaFree: {kb} kB\n")).map_err(|e| e.to_string())?;
    let short = s.prepare_performance(&saved.four);
    let started = workers()?.len();
    available(&saved, kb)?;
    let enough = s.prepare_performance(&saved.four);
    std::env::remove_var("OSCAIRN_MEMINFO");
    assert_eq!((short, started), (Ok(false), 0), "all of it the reserve's: not prepared, no worker started");
    assert_eq!(enough, Ok(true), "with the memory there it is");
    Ok(())
}

/// RFC 0045: with memory classes, instances kept warm are bounded by the device's memory, least recently used first, their
/// workers ending in the background; one in use never. The instrument is kept warm first, then the four; the third plays.
#[test]
fn instances_kept_warm_go_least_recently_used_first_when_the_device_is_short() -> Result<(), String> {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(saved) = saved()? else { return Ok(()) };
    std::env::remove_var("OSCAIRN_MEMINFO");
    let (mut s, mut audio) = warmed(&saved, &saved.one)?;
    let (idle, used) = (instances(&mut s, false), instances(&mut s, true));
    assert!(idle.len() == 2 && !used.is_empty(), "two plugins idle, the third's in use: {idle:?}");
    let mut b = Budget { cpu: 64.0, device: 1 << 40, ..Budget::default() };
    s.set_budget(b)?;
    blocks(&mut s, &mut audio, 2)?;
    let m = s.memory_state();
    assert!(m.opportunistic > 0 && m.committed > 0, "the warm instances' memory and the playing one's measured: {} and {}", m.opportunistic, m.committed);
    let before = workers()?;
    // Short by half the least recently used one's memory: it goes, and only it (what the session holds reserved counts too).
    let oldest = s.engine_timing(false).instances.iter().find(|i| !i.in_use && i.plugin == ONE).map_or(0, |i| i.memory);
    b.device = m.reserved + m.committed + m.opportunistic - (oldest / 2).max(1);
    s.set_budget(b)?;
    let after = instances(&mut s, false);
    assert!(after == BTreeMap::from([(FOUR.to_owned(), 4)]) && instances(&mut s, true) == used, "the least recently used goes, the one in use stays: {after:?}");
    let end = Instant::now() + Duration::from_secs(1);
    while workers()?.len() >= before.len() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(workers()?.len() < before.len(), "its worker ended in the background");
    // No room at all: every instance kept warm goes, none in use.
    b.device = m.committed;
    s.set_budget(b)?;
    assert!(instances(&mut s, false).is_empty() && instances(&mut s, true) == used, "no room: every instance kept warm goes, none in use");
    drop((audio, s));

    // Before a Performance is read, room for it: the instrument kept warm that it cannot take goes first, though newer, and
    // the four it may take stay. The four are kept warm first, then the instrument; the load has room for all but the instrument.
    let mut u = Session::new(RATE, FRAMES)?;
    let mut audio = u.take_audio().ok_or("no audio half")?;
    u.set_bundled_plugins(saved.folders.clone());
    for performance in [&saved.four, &saved.one, &saved.playing] {
        u.load_performance(performance, false)?;
        quiet(&mut u, &mut audio)?;
    }
    assert_eq!(instances(&mut u, false).values().sum::<usize>(), 5, "the four, then the instrument, kept warm");
    let (mut instrument_bytes, mut other_bytes) = (0, 0);
    for i in u.engine_timing(false).instances.iter().filter(|i| !i.in_use) {
        *(if i.plugin == ONE { &mut instrument_bytes } else { &mut other_bytes }) += i.memory;
    }
    let mut room = Budget { cpu: 64.0, device: 1 << 40, ..Budget::default() };
    u.set_budget(room)?;
    blocks(&mut u, &mut audio, 2)?;
    let n = u.memory_state();
    let estimate = u.estimate(&saved.four)?.memory;
    let fresh = estimate - estimate.min(other_bytes);
    if fresh <= instrument_bytes {
        println!("not checked: the load needs no more new memory than the instrument holds");
        return Ok(());
    }
    room.device = n.reserved + n.committed + fresh + n.opportunistic - instrument_bytes / 2;
    u.set_budget(room)?;
    assert_eq!(instances(&mut u, false).values().sum::<usize>(), 5, "all kept warm while nothing is opened");
    u.load_performance(&saved.four, false)?;
    let open = u.engine_timing(false).open;
    assert!(open.loaded == 0 && open.reused == 4 && instances(&mut u, false).is_empty(), "the instrument let go before the read, the four taken over: {open:?}");
    Ok(())
}
