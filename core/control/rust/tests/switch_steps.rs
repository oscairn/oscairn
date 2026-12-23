// SPDX-License-Identifier: AGPL-3.0-or-later
//! performance_switch.cpp's issue 330 on the Rust Session: the new Performance loads, and the last one's held notes ring
//! on only as far as that allows. What is silent goes first, then the least missed of what sounds fades out in 150 ms,
//! then all of it. Audio runs on a thread of its own, as on a device, at about 2.7 times its pace, so a fade made in the
//! load is heard in the blocks; the fixture instrument sounds its gain as a constant while a key is down, so each part's
//! level reads straight off the output.
//! Its own test binary: the environment is the process's.
mod common;
use common::*;
use oscairn_control::session::{Budget, ChainPlace, NoteZone, PartInput};
use oscairn_control::Session;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What the audio thread heard: every block's left channel, in order, and the blocks process() said it lost.
#[derive(Default)]
struct Heard {
    left: Mutex<Vec<f32>>,
    lost: Mutex<Vec<usize>>,
    block: AtomicUsize,
    done: AtomicBool,
    hold: AtomicBool,
    held: AtomicBool,
}
struct Live {
    s: Session,
    heard: Arc<Heard>,
    audio: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Live {
    fn drop(&mut self) {
        self.heard.done.store(true, SeqCst);
        if let Some(audio) = self.audio.take() {
            let _ = audio.join();
        }
    }
}
impl Live {
    fn new() -> Res<Live> {
        let Rig { mut audio, s } = session(FRAMES)?;
        let heard = Arc::new(Heard::default());
        let h = heard.clone();
        let audio = std::thread::spawn(move || {
            let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
            let mut next = Instant::now();
            while !h.done.load(SeqCst) {
                while h.hold.load(SeqCst) && !h.done.load(SeqCst) {
                    h.held.store(true, SeqCst);
                    std::thread::sleep(Duration::from_millis(1));
                }
                if !audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32) {
                    h.lost.lock().unwrap_or_else(PoisonError::into_inner).push(h.block.load(SeqCst));
                }
                h.left.lock().unwrap_or_else(PoisonError::into_inner).extend(l);
                h.block.fetch_add(1, SeqCst);
                next += Duration::from_millis(1);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Ok(Live { s, heard, audio: Some(audio) })
    }
    fn block(&self) -> usize {
        self.heard.block.load(SeqCst)
    }
    fn serve(&mut self, blocks: usize) -> Res {
        let until = self.block() + blocks;
        while self.block() < until {
            self.s.service()?;
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    }
    /// The left channel of `blocks`, or None (said) where the machine lost one of them: no fault of the engine.
    fn heard(&self, blocks: Range<usize>) -> Option<Vec<f32>> {
        if self.heard.lost.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|b| blocks.contains(b)) {
            eprintln!("the machine lost a block of {blocks:?}: not checked");
            return None;
        }
        self.heard.left.lock().unwrap_or_else(PoisonError::into_inner).get(blocks.start * FRAMES..blocks.end * FRAMES).map(<[f32]>::to_vec)
    }
    fn said(&self, text: &str) -> bool {
        self.s.session_status().notices.iter().any(|n| n.contains(text))
    }
    fn notes(&mut self, on: bool, keys: &[i32]) -> Res {
        keys.iter().try_for_each(|&k| self.s.note(on, k, if on { 0.8 } else { 0.0 }, 0).map(|_| ()))
    }
    /// `file` open, its instruments silent three seconds (free), then `keys` held.
    fn holding(file: &str, keys: &[i32]) -> Res<Live> {
        let mut l = Live::new()?;
        l.serve(4)?;
        l.s.load_performance(file, false)?;
        l.serve(1200)?;
        l.notes(true, keys)?;
        l.serve(20)?;
        Ok(l)
    }
    /// A memory budget the Performance `next` fits in with `beside` of the first instrument's memory to spare.
    fn room_for(&mut self, next: &str, beside: f64) -> Res {
        self.s.set_budget(cpu(64.0))?;
        self.s.forget_measurements();
        let one = self.s.estimate("")?.plugins.first().ok_or("nothing open")?.memory;
        let next = self.s.estimate(next)?.memory;
        allow(&mut self.s, next + (one as f64 * beside) as u64)?;
        self.s.forget_measurements();
        Ok(())
    }
}
fn cpu(cpu: f64) -> Budget {
    Budget { cpu, ..Budget::default() }
}
/// A memory budget of `bytes` for plugins: what the Session itself holds beside.
fn allow(s: &mut Session, bytes: u64) -> Res {
    let big = 1u64 << 40;
    s.set_budget(Budget { memory: big, ..cpu(64.0) })?;
    let own = big - s.estimate("")?.budget.memory;
    s.set_budget(Budget { memory: bytes + own, ..cpu(64.0) })
}
/// From `was` to `now`: the samples between the two (2 to 98 %), the largest step, and whether it reached and stayed.
fn transition(sound: &[f32], was: f32, now: f32) -> (usize, f32, bool) {
    let margin = 0.02 * (was - now).abs();
    let between = sound.iter().filter(|&&v| v > was.min(now) + margin && v < was.max(now) - margin).count();
    let step = sound.windows(2).map(|w| w.iter().copied().reduce(|a, b| (b - a).abs()).unwrap_or_default()).fold(0.0, f32::max);
    (between, step, sound.last().is_some_and(|v| (v - now).abs() < 1e-5))
}
/// A whole 150 ms linear fade has 96 % of its samples between; a cut has a few.
const WHOLE: usize = (0.96 * 0.15 * 48000.0) as usize - FRAMES / 2;

struct Saved {
    home: Home,
    instrument: String,
    /// A synth through a Delay: nothing of it is in the Performances of instruments.
    incoming: String,
}
fn saved(name: &str) -> Res<Option<Saved>> {
    let Some([synth, delay, instrument]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(None) };
    let home = Home::new(name)?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    std::env::set_var("OSCAIRN_SHARING", "memory");
    std::env::set_var("OSCAIRN_AUDIO_CORES", "3");
    place("", 0);
    let incoming = home.path("incoming");
    let mut s = session(FRAMES)?;
    let nodes = [s.add("synth", &synth, "")?, s.add("delay", &delay, "")?];
    let part = s.add_part("Part", PartInput::default(), None)?;
    for (i, n) in (0..).zip(nodes) {
        s.insert_into_part(part, i, n, ChainPlace::default())?;
    }
    s.commit()?;
    blocks(&mut s, FRAMES, 2)?;
    s.save_performance(&incoming)?;
    Ok(Some(Saved { home, instrument, incoming }))
}
impl Saved {
    /// `n` instruments, three keys each, the first at a gain of 0.2, each a hundredth louder than the last.
    fn many(&self, n: u8) -> Res<String> {
        let file = self.home.path(&format!("many-{n}"));
        let mut s = session(FRAMES)?;
        for i in 0..n {
            let node = s.add(&format!("instrument {i}"), &self.instrument, "")?;
            let keys = PartInput { zones: vec![NoteZone { low_key: 3 * i, high_key: 3 * i + 2, ..NoteZone::default() }], ..PartInput::default() };
            let part = s.add_part(&format!("Part {i}"), keys, None)?;
            s.insert_into_part(part, 0, node, ChainPlace::default())?;
            s.commit()?;
            assert!(s.set_parameter(node, 7, 0.2 + 0.01 * f64::from(i))?);
        }
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
}

/// Beside all four it does not fit, beside the one sounding it does: the three silent ones go, the held note rings on,
/// and nothing is said.
#[test]
fn the_silent_go_first() -> Res {
    let Some(saved) = saved("steps-silent")? else { return Ok(()) };
    let mut l = Live::holding(&saved.many(4)?, &[1])?;
    l.room_for(&saved.incoming, 1.5)?;
    assert!(!l.s.estimate(&saved.incoming)?.seamless, "beside all four it does not fit");
    let from = l.block();
    l.s.load_performance(&saved.incoming, false)?;
    l.serve(40)?;
    assert!(l.s.node_id("synth").is_some(), "the new Performance loaded");
    if let Some(sound) = l.heard(from..l.block() - 1) {
        assert_eq!(sound.iter().find(|&&v| v != 0.2), None, "the held note rings on through the change");
    }
    let r = l.s.session_status().ring_out;
    assert_eq!((r.released_silent, r.released_faded, r.cut, l.s.leaving().len()), (3, 0, 0, 1), "the three silent ones let go: {r:?}");
    assert!(l.s.session_status().notices.is_empty(), "and nothing said: {:?}", l.s.session_status().notices);
    Ok(())
}

/// Two held, the first with three keys, the second with one. Beside the first alone it fits: the second fades out and
/// goes, the first rings on, and a notice says so.
#[test]
fn the_least_missed_fades_out() -> Res {
    let Some(saved) = saved("steps-partly")? else { return Ok(()) };
    let mut l = Live::holding(&saved.many(2)?, &[0, 1, 2, 4])?;
    l.room_for(&saved.incoming, 1.5)?;
    let from = l.block();
    l.s.load_performance(&saved.incoming, false)?;
    l.serve(60)?;
    assert!(l.s.node_id("synth").is_some(), "the new Performance loaded");
    if let Some(sound) = l.heard(from - 1..l.block() - 1) {
        assert!(sound.first().is_some_and(|v| (v - 0.41).abs() < 1e-5), "both held before the change");
        let (between, step, reached) = transition(&sound, 0.41, 0.2);
        assert!(reached, "the first, with more notes held, rings on at its level: {:?}", sound.last());
        assert!(between >= WHOLE && step <= 0.05 * 0.21, "the second faded out, not cut: {between} samples between, a step of {step}");
    }
    let r = l.s.session_status().ring_out;
    assert_eq!((r.released_faded, r.cut), (1, 0), "{r:?}");
    assert!(l.said("faded out in 150 ms") && l.said("instrument 1"), "the notice names it: {:?}", l.s.session_status().notices);
    Ok(())
}

/// Not even beside the one held: all of it fades out in 150 ms and goes, said and counted; the new Performance loads.
#[test]
fn all_of_it_fades_out_where_nothing_fits_beside() -> Res {
    let Some(saved) = saved("steps-cut")? else { return Ok(()) };
    let mut l = Live::holding(&saved.many(1)?, &[1])?;
    l.room_for(&saved.incoming, 0.5)?;
    let from = l.block();
    l.s.load_performance(&saved.incoming, false)?;
    l.serve(60)?;
    assert!(l.s.node_id("synth").is_some(), "the new Performance loaded");
    if let Some(sound) = l.heard(from - 1..l.block() - 1) {
        let (between, step, reached) = transition(&sound, 0.2, 0.0);
        assert!(reached && between >= WHOLE && step <= 0.05 * 0.2, "faded out, not cut: {between} samples between, a step of {step}, silent: {reached}");
    }
    assert!(l.said("could not ring out") && l.said("faded out in 150 ms"), "said: {:?}", l.s.session_status().notices);
    assert_eq!(l.s.session_status().ring_out.cut, 1, "and counted");
    let status = ask(&mut oscairn_control::JsonRpc::new(), &mut l.s, "session.status", "{}");
    assert!(status.contains(r#""ringOut":{"cut":1,"#), "in the protocol's status too: {status}");
    Ok(())
}

/// A switch refused after the fade began gives the open Performance its sound back.
#[test]
fn a_failed_load_brings_the_faded_back() -> Res {
    let Some(saved) = saved("steps-unfade")? else { return Ok(()) };
    let mut l = Live::holding(&saved.many(1)?, &[1])?;
    l.room_for(&saved.incoming, 0.5)?;
    let document = std::path::Path::new(&saved.incoming).join("performance.json");
    let text = std::fs::read_to_string(&document).map_err(|e| e.to_string())?;
    let broken = text.replace(r#""parts":"#, r#""parts":7,"was":"#); // what the estimate does not read
    assert_ne!(broken, text);
    std::fs::write(&document, broken).map_err(|e| e.to_string())?;
    let from = l.block();
    let why = l.s.load_performance(&saved.incoming, false).err().ok_or("a damaged Performance is refused")?;
    l.serve(60)?;
    assert!(l.s.node_id("instrument 0").is_some(), "the open Performance stays: {why}");
    if let Some(sound) = l.heard(from..l.block() - 1) {
        assert!(sound.contains(&0.0), "it had faded out");
        assert_eq!(sound.last(), Some(&0.2), "its held note is back at its level");
    }
    assert_eq!(l.s.session_status().ring_out.cut, 0, "nothing was cut");
    Ok(())
}

/// The same Performance again with a key held, where two copies do not fit: its instrument is kept as it is, and the note
/// plays on until its key comes up.
#[test]
fn the_same_performance_again_keeps_what_it_holds() -> Res {
    let Some(saved) = saved("steps-same")? else { return Ok(()) };
    let file = saved.many(1)?;
    let mut l = Live::holding(&file, &[1])?;
    l.s.set_budget(cpu(64.0))?;
    l.s.forget_measurements();
    let both = l.s.estimate("")?.memory + l.s.estimate(&file)?.memory;
    allow(&mut l.s, both - 1)?;
    l.s.forget_measurements();
    let e = l.s.estimate(&file)?;
    assert!(e.fits && e.seamless, "the instance it keeps is counted once: {e:?}");
    let from = l.block();
    l.s.load_performance(&file, false)?;
    let open = l.s.engine_timing(false).open;
    l.serve(40)?;
    assert_eq!((open.kept, open.loaded, l.s.leaving().len()), (1, 0, 0), "kept as it is, nothing beside it");
    if let Some(sound) = l.heard(from..l.block() - 1) {
        assert_eq!(sound.iter().find(|&&v| v != 0.2), None, "the held note plays on through the change");
    }
    let r = l.s.session_status().ring_out;
    assert_eq!((r.kept, r.cut, r.released_silent), (1, 0, 0), "{r:?}");
    l.notes(false, &[1])?;
    l.serve(10)?;
    if let Some(sound) = l.heard(l.block() - 2..l.block() - 1) {
        assert_eq!(sound.last(), Some(&0.0), "the key's release reaches the instance kept");
    }
    Ok(())
}

/// Short of CPU alone the silent are not let go: carried over, a return takes them back holding their state.
#[test]
fn short_of_cpu_alone_the_silent_stay() -> Res {
    let Some(saved) = saved("steps-cpu")? else { return Ok(()) };
    std::env::set_var("OSCAIRN_AUDIO_CORES", "1");
    let four = saved.many(4)?;
    let mut l = Live::holding(&four, &[1])?;
    l.s.set_budget(cpu(64.0))?;
    l.s.forget_measurements();
    let next = l.s.estimate(&saved.incoming)?.cpu;
    let one = l.s.estimate("")?.plugins.first().ok_or("nothing open")?.cpu;
    l.s.set_budget(cpu(next + 1.5 * one))?;
    l.s.forget_measurements();
    let e = l.s.estimate(&saved.incoming)?;
    assert!(e.fits && !e.seamless && e.fades, "beside all four it does not fit, the memory is there: {e:?}");
    let from = l.block();
    l.s.load_performance(&saved.incoming, false)?;
    let rang = l.heard(from..l.block());
    let r = l.s.session_status().ring_out;
    assert_eq!((r.released_silent, r.faded, r.cut), (0, 0, 0), "nothing let go, no fade: {r:?}");
    if let Some(sound) = rang {
        assert_eq!(sound.iter().find(|&&v| v != 0.2), None, "the held note rings on");
    }
    l.notes(false, &[1])?;
    l.serve(2600)?;
    l.s.set_budget(Budget::default())?;
    l.s.load_performance(&four, false)?;
    let open = l.s.engine_timing(false).open;
    assert_eq!((open.kept, open.loaded), (4, 0), "the return takes all four back holding their state");

    // Not even beside the one sounding: its tail fades out in 150 ms beside the new one, not before it.
    l.serve(1200)?;
    l.notes(true, &[1])?;
    l.serve(20)?;
    l.s.set_budget(cpu(next + 0.5 * one))?;
    l.s.forget_measurements();
    let from = l.block();
    l.s.load_performance(&saved.incoming, false)?;
    l.serve(300)?;
    if let Some(sound) = l.heard(from - 1..l.block() - 1) {
        let (between, step, reached) = transition(&sound, 0.2, 0.0);
        assert!(reached && between >= WHOLE * 3 / 4 && step <= 0.05 * 0.2, "faded out, not cut: {between} samples between, a step of {step}, silent: {reached}");
    }
    let r = l.s.session_status().ring_out;
    assert_eq!((r.faded, r.fade_ended, r.cut, l.s.leaving().len()), (1, 1, 0, 0), "counted, and gone once unheard: {r:?}");
    assert!(l.said("CPU would not keep up"), "said: {:?}", l.s.session_status().notices);
    Ok(())
}

/// Nothing sounding, and the two do not fit together: nothing is heard, so nothing is given up. The last one's silent
/// instances go as the memory needs, and one kept warm from before stays where there is room for it.
#[test]
fn with_nothing_sounding_the_warm_stay() -> Res {
    let Some(saved) = saved("steps-warm")? else { return Ok(()) };
    let mut l = Live::holding(&saved.many(1)?, &[])?; // kept warm, then
    l.s.load_performance(&saved.incoming, false)?;
    l.serve(1300)?;
    let warm = |l: &mut Live| l.s.engine_timing(false).instances.iter().filter(|i| !i.in_use).count();
    assert_eq!((warm(&mut l), l.s.leaving().len()), (1, 0), "the first's instrument kept warm");
    // The next: another synth through a Delay, which takes over the open one's. Room for it beside all but a byte of that.
    let other = saved.home.path("other");
    l.s.save_performance(&other)?;
    l.s.load_performance(&saved.incoming, false)?;
    l.serve(1300)?;
    let mut b = Budget { device: 1 << 40, ..cpu(64.0) };
    l.s.set_budget(b)?;
    l.s.forget_measurements();
    let (next, open) = (l.s.estimate(&other)?.memory, l.s.estimate("")?.memory);
    b.device = l.s.memory_state().reserved + next + open - 1;
    l.s.set_budget(b)?;
    let e = l.s.estimate(&other)?;
    assert!(e.fits && !e.seamless, "it fits alone, not beside the open one: {e:?}");
    let warm_before = warm(&mut l);
    l.s.load_performance(&other, false)?;
    let r = l.s.session_status().ring_out;
    assert!(r.cut == 0 && r.released_silent > 0 && l.s.session_status().notices.is_empty(), "let go in silence: {r:?}");
    assert_eq!((warm_before, warm(&mut l)), (1, 1), "the instrument stays kept warm");
    Ok(())
}

/// A callback stopped for good does not hold a switch: the fade gives up on it.
#[test]
fn stopped_audio_does_not_hold_the_switch() -> Res {
    let Some(saved) = saved("steps-stopped")? else { return Ok(()) };
    let mut l = Live::holding(&saved.many(1)?, &[1])?;
    l.room_for(&saved.incoming, 0.5)?;
    l.heard.hold.store(true, SeqCst);
    while !l.heard.held.load(SeqCst) {
        std::thread::yield_now();
    }
    l.s.load_performance(&saved.incoming, false)?;
    let open = l.s.engine_timing(false).open;
    let fade = open.total - open.read - open.publish;
    assert!(fade < 5.0 * 150.0, "the switch waited {fade} ms for a fade nothing plays");
    l.heard.hold.store(false, SeqCst);
    Ok(())
}

/// All notes off ends the last Performance's notes ringing out at once, counted.
#[test]
fn a_panic_ends_what_rings_out() -> Res {
    let Some(saved) = saved("steps-panic")? else { return Ok(()) };
    let mut l = Live::holding(&saved.many(1)?, &[1])?;
    l.s.load_performance(&saved.incoming, false)?;
    l.serve(20)?;
    assert_eq!((l.s.leaving().len(), l.s.session_status().ring_out.panic_ended), (1, 0), "its note rings on");
    l.s.all_notes_off();
    l.serve(40)?;
    let r = l.s.session_status().ring_out;
    assert_eq!((l.s.leaving().len(), r.panic_ended, r.limit_ended), (0, 1, 0), "{r:?}");
    Ok(())
}

/// A key held through two changes whose sounds are all prepared on the one playing instance: a route rings one sound out,
/// so the oldest is choked at the second, said and counted.
#[test]
fn a_tail_from_two_performances_ago_is_choked() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("steps-choked")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    std::env::set_var("OSCAIRN_SHARING", "memory");
    place("", 0);
    let mut files = Vec::new();
    for i in 0..3 {
        let mut s = session(FRAMES)?;
        let node = s.add("synth", &synth, "")?;
        let part = s.add_part("Part", PartInput::default(), None)?;
        s.insert_into_part(part, 0, node, ChainPlace::default())?;
        s.commit()?;
        let sound = s.prepare_sound(node, &format!("Ring {i}"), &[(1, 0.3 + 0.2 * f64::from(i))], "", "", "", "", "").map_err(|e| e.message)?;
        assert!(s.select_sound(node, sound, -1).map_err(|e| e.message)?);
        blocks(&mut s, FRAMES, 2)?;
        files.push(home.path(&format!("ring-{i}")));
        s.save_performance(files.last().ok_or("no file")?)?;
    }
    let mut l = Live::new()?;
    for (i, file) in files.iter().enumerate() {
        l.s.load_performance(file, false)?;
        l.serve(20)?;
        let r = l.s.session_status().ring_out;
        assert_eq!((r.choked_older, l.said("two Performances ago")), if i == 2 { (1, true) } else { (0, false) }, "change {i}: {:?}", l.s.session_status().notices);
        l.notes(true, &[60])?;
        l.serve(20)?;
    }
    Ok(())
}

/// The middle rule (RFC 0021): of the last one's silent instances, one past those that stay kept warm is taken over first.
#[test]
fn an_instance_past_the_warm_limit_is_taken_over_first() -> Res {
    let Some(saved) = saved("steps-middle")? else { return Ok(()) };
    let (other, all) = (saved.many(1)?, saved.many(WARM + 1)?);
    let mut l = Live::holding(&all, &[])?;
    let (first, last) = (node(&l.s, "instrument 0")?, node(&l.s, &format!("instrument {WARM}"))?);
    l.s.load_performance(&other, false)?;
    let open = l.s.engine_timing(false).open;
    assert_eq!((open.loaded, open.reused), (0, 1), "{open:?}");
    let leaving = l.s.leaving();
    assert!(leaving.contains(&first) && !leaving.contains(&last), "{last} is taken over, {first} kept: {leaving:?}");
    Ok(())
}
/// How many instances stay kept warm with no memory classes (load.rs's WARM_LIMIT).
const WARM: u8 = 32;

impl Saved {
    /// One instrument at `gain` in a part at `level`, through a master at `master`.
    fn single(&self, name: &str, gain: f64, level: f64, master: f64) -> Res<String> {
        let file = self.home.path(name);
        let mut s = session(FRAMES)?;
        let node = s.add("instrument", &self.instrument, "")?;
        let part = s.add_part("Part", PartInput::default(), None)?;
        s.insert_into_part(part, 0, node, ChainPlace::default())?;
        s.commit()?;
        assert!(s.set_parameter(node, 7, gain)?, "instrument gain");
        s.set_part_level(part, level, false)?;
        s.set_master(master, 0.0)?;
        blocks(&mut s, FRAMES, 2)?;
        s.save_performance(&file)?;
        Ok(file)
    }
}
/// What a Session that switched to `file` sounds like against one that opened it: a note on four keys, sample for sample.
fn compare(switched: &mut Rig, file: &str, start: usize, what: &str) -> Res {
    let mut fresh = session(FRAMES)?;
    fresh.load_performance(file, false)?;
    let mut energy = 0.0_f64;
    for b in 0..600 {
        for key in [20, 60, 70, 100] {
            if b == start + key as usize % 7 {
                switched.note(true, key, 0.8, 0)?;
                fresh.note(true, key, 0.8, 0)?;
            }
            if b == 150 + key as usize % 5 {
                switched.note(false, key, 0.0, 0)?;
                fresh.note(false, key, 0.0, 0)?;
            }
        }
        let (x, y) = (block(switched, FRAMES)?, block(&mut fresh, FRAMES)?);
        assert!(x == y, "{what}: different at block {b}");
        energy += x.0.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
    }
    assert!(energy > 1e-3, "{what}: audible");
    Ok(())
}

/// A Performance's levels start at its own, as when it opens in a new Session, not ramp from the last one's in the block the
/// change is heard in: L's part and master are low, M's full.
#[test]
fn levels_start_at_their_own() -> Res {
    let Some(saved) = saved("steps-levels")? else { return Ok(()) };
    let (l, m) = (saved.single("levels-l", 0.5, 0.25, 0.5)?, saved.single("levels-m", 0.5, 1.0, 1.0)?);
    let mut t = session(FRAMES)?;
    t.load_performance(&l, false)?;
    blocks(&mut t, FRAMES, 10)?;
    t.load_performance(&m, false)?;
    compare(&mut t, &m, 0, "levels: L -> M")?;
    blocks(&mut t, FRAMES, 1200)?; // quiet: every plugin silent the three seconds ringing out asks
    t.load_performance(&l, false)?;
    compare(&mut t, &l, 0, "levels: M -> L")
}

/// A taken-over instance is reset: a voice left under the silence threshold (KICK_FIXTURE_STUCK, which no release or state load
/// ends) must not sound in Q, which takes P's instance kept warm.
#[test]
fn a_taken_over_instance_is_reset() -> Res {
    let Some(saved) = saved("steps-stuck")? else { return Ok(()) };
    let (p, q) = (saved.single("stuck-p", 1e-6, 1.0, 1.0)?, saved.single("stuck-q", 0.5, 1.0, 1.0)?);
    fixture_env("KICK_FIXTURE_STUCK", Some("1"));
    let mut t = session(FRAMES)?;
    t.load_performance(&p, false)?;
    t.note(true, 60, 1.0, 0)?;
    blocks(&mut t, FRAMES, 10)?;
    t.note(false, 60, 0.0, 0)?;
    blocks(&mut t, FRAMES, 1200)?;
    t.load_performance(&saved.incoming, false)?; // shares nothing: P's instance rings out and is kept warm
    for _ in 0..48000 * 31 / FRAMES {
        if t.leaving().is_empty() {
            break;
        }
        block(&mut t, FRAMES)?;
    }
    t.load_performance(&q, false)?;
    let open = t.engine_timing(false).open;
    assert_eq!((open.reused, open.kept, open.loaded), (1, 0, 0), "Q takes over P's instance kept warm: {open:?}");
    let result = compare(&mut t, &q, 3, "stuck: P's instance kept warm, then Q's");
    fixture_env("KICK_FIXTURE_STUCK", None);
    result
}
