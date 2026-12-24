// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("oscairn-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn ram(&self) -> PathBuf {
        self.0.join("ram")
    }
    fn logs(&self) -> PathBuf {
        self.0.join("Logs")
    }
    fn capture(&self, name: &str) -> Capture {
        let name = name.to_string();
        Capture::new(&self.ram(), Box::new(move || name.clone()), 7)
    }
    fn keeper(&self) -> Keeper {
        Keeper::new(&self.ram(), &self.logs(), "0.0.1")
    }
    fn system(&self) -> String {
        read(&self.logs(), "system")
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn lines(text: &str) -> Vec<Line> {
    text.lines().map(|l| Line::parse(l).unwrap_or_else(|| panic!("not a line: {l}"))).collect()
}
fn words(all: &[Line]) -> Vec<(char, &str)> {
    all.iter().map(|l| (l.level.letter(), l.text.as_str())).collect()
}

#[test]
fn a_line_has_its_time_level_source_and_process() {
    let d = Dir::new("line");
    let mut c = d.capture("engine");
    let before = now();
    c.take(b"plain\n<4>a warn");
    c.take(b"ing: with a colon\n<3>an error\n<7>debug\nthread 'main' (1) panicked at src/x.rs:1:1:\nlibc++abi: terminating\n\nno end");
    c.end();
    let text = read(&d.ram(), "engine");
    assert!(text.lines().next().unwrap().ends_with(" I engine[7]: plain"), "{text}");
    let all = lines(&text);
    let expected = [
        ('I', "plain"),
        ('W', "a warning: with a colon"),
        ('E', "an error"),
        ('E', "thread 'main' (1) panicked at src/x.rs:1:1:"),
        ('E', "libc++abi: terminating"),
        ('I', "no end"),
    ];
    assert_eq!(words(&all), expected, "a debug line and an empty one are left out");
    // A line's time is rounded to a millisecond, so it can be a little after now.
    assert!(all.iter().all(|l| l.source == "engine" && l.time >= before - 0.001 && l.time <= now() + 0.001));
}

#[test]
fn debug_lines_are_kept_only_while_debug_is_on() {
    let d = Dir::new("debug");
    let mut c = d.capture("engine");
    set_debug(&d.ram(), true).unwrap();
    assert!(debug(&d.ram()));
    c.take(b"<7>one\n");
    set_debug(&d.ram(), false).unwrap();
    set_debug(&d.ram(), false).unwrap(); // off already is no error
    c.take(b"<7>two\n");
    assert_eq!(words(&lines(&read(&d.ram(), "engine"))), [('D', "one")]);
}

// #143: a worker printing as fast as it can fills only its own ring; the engine's lines are all there.
#[test]
fn a_flood_fills_only_its_own_ring() {
    let d = Dir::new("flood");
    let (mut engine, mut worker) = (d.capture("engine"), d.capture("worker-org.test.noisy"));
    let flood = "<4>x".to_string() + &"y".repeat(900) + "\n";
    let start = Instant::now();
    let mut said = 0;
    while start.elapsed() < Duration::from_millis(2500) {
        worker.take(flood.repeat(50).as_bytes());
        engine.take(format!("line {said}\n").as_bytes());
        said += 1;
        std::thread::sleep(Duration::from_millis(20));
    }
    worker.end();
    let ring = |n: &str| size(&path(&d.ram(), n)) + size(&older(&path(&d.ram(), n)));
    assert!(ring("worker-org.test.noisy") <= WORKER_RING, "{}", ring("worker-org.test.noisy"));
    let engine = lines(&read(&d.ram(), "engine"));
    assert_eq!(engine.len(), said, "the engine's lines are all there");
    let worker = read(&d.ram(), "worker-org.test.noisy");
    assert!(worker.lines().last().unwrap().contains("more lines in a second were dropped"), "how many were dropped is said");
    assert_eq!(read(&d.ram(), "problems").lines().count(), WORKER_PROBLEMS as usize, "nor does it push others out of the shared ring");
}

#[test]
fn a_source_writes_at_most_its_rate() {
    let d = Dir::new("rate");
    let mut c = d.capture("engine");
    c.take("a\n".repeat(1000).as_bytes());
    c.end();
    let all = lines(&read(&d.ram(), "engine"));
    assert_eq!(all.len(), 201);
    assert_eq!(all[200].text, "800 more lines in a second were dropped");
}

#[test]
fn every_ring_together_stays_within_its_share() {
    let d = Dir::new("ram");
    for i in 0..90 {
        for _ in 0..2 {
            let mut c = d.capture(&format!("worker-{i}"));
            c.take(format!("{}\n", "z".repeat(900)).repeat(60).as_bytes());
        }
    }
    let total: u64 = files(&d.ram()).iter().map(|f| f.1).sum();
    assert!(total <= RAM, "{total}");
    assert!(!read(&d.ram(), "worker-89").is_empty(), "the last one is there");
    assert!(read(&d.ram(), "worker-0").is_empty(), "the oldest went");
}

// Whatever a plugin prints: no panic, no line of its own making, bounded.
#[test]
fn hostile_output_is_one_bounded_line() {
    let d = Dir::new("hostile");
    let mut c = d.capture("worker-x");
    for _ in 0..100 {
        c.take(&[b'q'; 10_000]);
    }
    assert!(c.line.len() <= LINE, "a line with no end is not kept whole");
    c.take(b"\n\xff\xfe<\x1b[31m\r+1.000 E engine[1]: forged\n<9>odd\n<\n<3>\n");
    c.end();
    let text = read(&d.ram(), "worker-x");
    let all = lines(&text);
    assert!(all[0].text.ends_with("q...") && all[0].text.len() <= LINE + 3);
    assert!(all.iter().all(|l| l.source == "worker-x"), "{text}");
    assert!(!text.contains('\x1b') && !text.contains('\r'));
    assert_eq!(worker_name("../../etc/pa\nss"), "worker-.._.._etc_pa_ss");
    assert_eq!(worker_name(&"é".repeat(500)).len(), 107);
}

#[test]
fn what_is_no_line_is_refused() {
    for bad in
        ["", "+", "+1.0", "+1.0 E", "+x E engine: a", "+nan E engine: a", "+-1 E engine: a", "+inf W e: a", "+1 Q engine: a", "+1.0 E engine", "# boot x"]
    {
        assert_eq!(Line::parse(bad), None, "{bad}");
    }
    let l = Line::parse("+1.5 W engine: no process").unwrap();
    assert_eq!((l.time, l.source.as_str(), l.text.as_str()), (1.5, "engine", "no process"));
}

#[test]
fn the_users_folder_is_written_as_a_tilde() {
    let homes = ["C:\\\\Users\\\\ann", "C:\\Users\\ann", "/home/ann"].map(String::from);
    assert_eq!(without("cannot read /home/ann/a and /home/ann, not /home/anna/b", &homes), "cannot read ~/a and ~, not /home/anna/b");
    assert_eq!(without(r#"{"file":"C:\\Users\\ann\\x"} C:\Users\ann\y"#, &homes), r#"{"file":"~\\x"} ~\y"#);
    let d = Dir::new("home");
    let mut c = d.capture("shell");
    let home = homes_of_this_process();
    c.take(format!("cannot read {home}/Music/song\n").as_bytes());
    assert_eq!(lines(&read(&d.ram(), "shell"))[0].text, "cannot read ~/Music/song");
}
fn homes_of_this_process() -> String {
    std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap()
}

// #143: after a power cut the warnings up to a minute before it are there. The power cut: the rings' folder (RAM) gone, no end().
#[test]
fn after_a_power_cut_the_warnings_up_to_a_minute_before_are_there() {
    let d = Dir::new("cut");
    let (mut c, mut k) = (d.capture("engine"), d.keeper());
    let t = Instant::now();
    c.take(b"<4>first\nnot kept\n");
    assert!(k.tick(t) > 0);
    c.take(b"<4>second\n");
    for s in 1..60 {
        assert_eq!(k.tick(t + Duration::from_secs(s)), 0, "at most once a minute ({s} s)");
    }
    assert!(k.tick(t + Duration::from_secs(60)) > 0, "a minute later it is written");
    c.take(b"<4>third\n");
    k.tick(t + Duration::from_secs(61));
    drop(k);
    std::fs::remove_dir_all(d.ram()).unwrap();
    let kept = d.system();
    let (head, rest) = kept.split_once('\n').unwrap();
    assert_eq!(head, format!("# boot {}, Oscairn 0.0.1", boot()));
    assert_eq!(words(&lines(rest)), [('W', "first"), ('W', "second")]);
    let after = problems(&d.ram(), &d.logs());
    assert_eq!(after.iter().map(|p| p.line.text.as_str()).collect::<Vec<_>>(), ["second", "first"], "the newest first");
}

#[test]
fn an_error_of_the_engines_is_kept_at_once_a_plugins_is_not() {
    let d = Dir::new("urgent");
    let (mut c, mut w, mut k) = (d.capture("engine"), d.capture("worker-x"), d.keeper());
    let t = Instant::now();
    c.take(b"<4>first\n");
    assert!(k.tick(t) > 0);
    w.take(b"<3>a plugin's\n");
    assert_eq!(k.tick(t + Duration::from_secs(20)), 0);
    c.take(b"<3>worker crashed\n");
    assert_eq!(k.tick(t + Duration::from_secs(5)), 0, "but not more often than every ten seconds");
    assert!(k.tick(t + Duration::from_secs(20)) > 0);
}

// The worst any source can make the disk take: an error as often as it can for an hour. Idle, nothing.
#[test]
fn an_hour_writes_less_than_a_mebibyte() {
    let d = Dir::new("hour");
    let mut k = d.keeper();
    let t = Instant::now();
    let idle: u64 = (0..3600).map(|s| k.tick(t + Duration::from_secs(s))).sum();
    assert_eq!(idle, 0);
    let line = format!("+1.000 E engine[7]: {}\n", "e".repeat(900));
    let mut wrote = 0;
    for s in 3600..7200 {
        let pending = path(&d.ram(), "pending");
        if size(&pending) + line.len() as u64 <= A_MINUTE {
            append(&pending, line.as_bytes()).unwrap();
        }
        wrote += k.tick(t + Duration::from_secs(s));
    }
    assert!(wrote > 500 << 10 && wrote < 1 << 20, "{wrote}");
}

#[test]
fn more_than_a_minutes_share_waits_in_ram_alone() {
    let d = Dir::new("share");
    let mut c = d.capture("engine");
    c.take(format!("<3>{}\n", "e".repeat(900)).repeat(PROBLEMS as usize).as_bytes());
    let pending = read(&d.ram(), "pending");
    assert!(pending.len() as u64 <= A_MINUTE && pending.len() as u64 > A_MINUTE - 1000, "{}", pending.len());
    assert!(lines(&pending).iter().all(|l| l.level == Level::Error), "whole lines");
    assert!(size(&path(&d.ram(), "problems")) > A_MINUTE, "it is in the ring");
}

#[test]
fn the_disk_keeps_two_mebibytes_of_warnings() {
    let d = Dir::new("rotate");
    let mut k = d.keeper();
    let batch = format!("+1.000 W engine[7]: {}\n", "w".repeat(900)).repeat(16);
    let mut t = Instant::now();
    for _ in 0..300 {
        make(&d.ram()).unwrap();
        append(&path(&d.ram(), "pending"), batch.as_bytes()).unwrap();
        assert!(k.tick(t) > 0);
        t += Duration::from_secs(60);
    }
    let all = files(&d.logs());
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|f| f.1 <= SYSTEM_LOG), "{all:?}");
    for (f, ..) in all {
        assert!(std::fs::read_to_string(f).unwrap().starts_with("# boot "), "each file says its boot");
    }
}

#[test]
fn one_reader_writes_the_disk_and_the_next_takes_over() {
    let d = Dir::new("one");
    let (mut a, mut b) = (d.keeper(), d.keeper());
    let mut c = d.capture("engine");
    a.tick(Instant::now());
    c.take(b"<4>one\n");
    assert_eq!(b.tick(Instant::now()), 0);
    assert!(a.tick(Instant::now()) > 0);
    drop(a);
    c.take(b"<4>two\n");
    assert!(b.tick(Instant::now()) > 0);
    assert_eq!(d.system().matches(" W engine").count(), 2);
}

#[test]
fn an_end_keeps_the_tails_of_the_last_three_boots() {
    let d = Dir::new("boots");
    for boot in ["b1", "b2", "b3", "b4"] {
        let mut c = d.capture("engine");
        c.take(format!("in {boot}\n<4>last word of {boot}\n").as_bytes());
        c.take(format!("{}\n", "f".repeat(900)).repeat(190).as_bytes());
        let mut k = d.keeper();
        k.boot = boot.into();
        k.tick(Instant::now());
        c.take(b"<4>and one within the minute\n"); // not due for the disk yet
        k.end();
        assert!(d.system().ends_with("and one within the minute\n"));
        std::fs::remove_dir_all(d.ram()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut boots: Vec<_> = std::fs::read_dir(d.logs().join("boots")).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
    boots.sort();
    assert_eq!(boots, ["b2", "b3", "b4"]);
    let kept = size(&d.logs().join("boots/b4/engine.log"));
    assert!(kept > TAIL / 2 && kept <= TAIL, "{kept}");
    assert!(d.system().contains("last word of b1") && d.system().contains("last word of b4"), "what was pending is written at the end");
    let found = problems(&d.ram(), &d.logs());
    assert_eq!((found[1].line.text.as_str(), found[1].earlier.as_deref()), ("last word of b4", Some("b4")));
}

#[test]
fn the_logs_folder_is_bounded_and_links_are_not_followed() {
    let d = Dir::new("logs");
    let apps = d.logs().join("apps");
    std::fs::create_dir_all(&apps).unwrap();
    for i in 0..12 {
        std::fs::write(apps.join(format!("a{i}.log")), vec![b'a'; 1 << 20]).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    let outside = d.0.join("outside");
    std::fs::write(&outside, "mine").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, apps.join("link.log")).unwrap();
    d.keeper().end();
    let left = files(&d.logs());
    assert!(left.iter().map(|f| f.1).sum::<u64>() <= LOGS);
    assert!(!apps.join("a0.log").exists() && apps.join("a11.log").exists(), "the oldest went first");
    assert_eq!(std::fs::read_to_string(outside).unwrap(), "mine");
}

#[test]
fn a_problem_in_the_ring_and_on_the_disk_is_one() {
    let d = Dir::new("both");
    let (mut c, mut k) = (d.capture("engine"), d.keeper());
    c.take(b"<4>kept\n");
    assert!(k.tick(Instant::now()) > 0);
    c.take(b"<3>only in RAM yet\n");
    let all = problems(&d.ram(), &d.logs());
    assert_eq!(all.iter().map(|p| p.line.text.as_str()).collect::<Vec<_>>(), ["only in RAM yet", "kept"]);
    assert!(all.iter().all(|p| p.earlier.is_none()));
}

#[test]
fn missed_blocks_are_said_in_the_minute_they_were_missed() {
    let mut m = Misses::default();
    m.add("org.a", 3);
    m.add("org.b", 0);
    assert_eq!(m.due(600.0), ["plugin org.a missed 3 blocks"], "the first at once");
    m.add("org.a", 1);
    m.add("org.a", 4);
    assert!(m.due(601.0).is_empty() && m.due(657.0).is_empty(), "the rest wait");
    assert_eq!(m.due(658.5), ["plugin org.a missed 5 blocks"], "and are said before the minute ends");
    m.add("org.a", 2);
    assert!(m.due(659.5).is_empty(), "two lines a minute at most");
    assert_eq!(m.due(660.5), ["plugin org.a missed 2 blocks"], "a new minute: at once again");
    let line = |who: &str, text: &str| Line { time: 1.0, level: Level::Warning, source: who.into(), text: text.into() };
    assert_eq!(missed(&line("engine", "plugin org.a missed 5 blocks")), Some(("org.a", 5)));
    assert_eq!(missed(&line("worker-org.b", "plugin org.a missed 5 blocks")), None, "a plugin cannot blame another");
    assert_eq!(missed(&line("engine", "plugin org.a missed many blocks")), None);
}

#[test]
fn a_reader_reads_to_the_end_and_keeps_the_last_words() {
    let d = Dir::new("run");
    let (from, mut to) = std::io::pipe().unwrap();
    let (ram, logs) = (d.ram(), d.logs());
    let reader = std::thread::spawn(move || run(from, &ram, &logs, "engine", 42, "0.0.1", false));
    to.write_all(b"up\n<3>going down").unwrap();
    drop(to);
    reader.join().unwrap();
    assert!(d.system().trim_end().ends_with("E engine[42]: going down"), "{}", d.system());
    assert!(d.logs().join("boots").join(boot()).join("engine.log").is_file());
}
