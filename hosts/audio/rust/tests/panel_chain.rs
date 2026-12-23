// SPDX-License-Identifier: AGPL-3.0-or-later
//! The panel reader into a Session (devices/roland-fantom0/tests/panel_reader.cpp's session, holdJack and lever): messages the unit sends
//! through a pipe, read by the PanelReader, played by the sink the engine's shell gives it (`controller_control`), and the sound
//! the parts make. The fixture is the one the C++ test is given (OSCAIRN_TEST_MEMORY, kick-clap-fixture-normal); without it the tests
//! are skipped. The shipped FANTOM-07 map is the map the reader reads.
#![cfg(all(unix, feature = "roland-fantom0"))]
use oscairn_control::session::{pedals_from, Assignment, AssignmentKind, ControlGroup, ControlInput, ControlInputKind, PartInput, SessionAudio};
use oscairn_control::Session;
use oscairn_fantom_link as link;
use oscairn_fantom_link::{PanelMap, PanelReader};
use std::io::Write;
use std::os::fd::IntoRawFd;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FRAMES: usize = 64;
static ONE: Mutex<()> = Mutex::new(());

struct Rig {
    audio: SessionAudio,
    s: Session,
}

fn fixture() -> Option<String> {
    let found = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|path| !path.is_empty());
    if found.is_none() {
        eprintln!("skipped: OSCAIRN_TEST_MEMORY names the fixture plugin");
    }
    found
}

/// A Session whose data folder is the test's own, never the real one.
fn rig(name: &str) -> (Rig, std::path::PathBuf) {
    let home = std::env::temp_dir().join(format!("oscairn-panel-chain-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("a data folder");
    std::env::set_var("OSCAIRN_DATA_HOME", &home);
    let mut s = Session::new(48000.0, FRAMES as u32).expect("a session");
    let audio = s.take_audio().expect("an audio half");
    (Rig { audio, s }, home)
}

fn render(rig: &mut Rig) -> [f32; 2] {
    let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
    assert!(rig.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32), "render");
    [l[FRAMES - 1], r[FRAMES - 1]]
}

fn input(i: link::ControlInput) -> ControlInput {
    let kind = match i.kind {
        link::InputKind::Absolute => ControlInputKind::Absolute,
        link::InputKind::Relative => ControlInputKind::Relative,
        link::InputKind::Switch => ControlInputKind::Switch,
    };
    ControlInput { kind, value: i.value }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-5
}

/// A layout for the test: byte 0 is 0x80 and the kind, byte 1 the id, bytes 2 and 3 a 14-bit value, byte 2 the encoder's signed step.
fn map_json(controls: &str) -> String {
    format!(
        r#"{{"format": "oscairn.panel-map", "version": 1, "protocol": "roland-i2c-slave",
            "layout": {{"kind": {{"bytes": [0], "mask": 15}}, "kinds": {{"encoder": 0, "analog": 1, "switchOn": 2, "switchOff": 3}},
                       "id": {{"bytes": [1], "mask": 127}}, "value": {{"bytes": [2, 3], "bits": 7}}, "delta": {{"bytes": [2], "mask": 127, "signed": true}},
                       "analogMax": 1000, "encoderStep": 0.01}},
            "controls": [{controls}]}}"#
    )
}

fn message(kind: u8, id: u8, value: u16) -> [u8; 4] {
    [0x80 | kind, id, ((value >> 7) & 0x7F) as u8, (value & 0x7F) as u8]
}

/// What the sink heard, and the Session it plays.
struct Chain {
    session: Arc<Mutex<Rig>>,
    heard: Arc<AtomicUsize>,
    writer: std::io::PipeWriter,
    sent: usize,
    reader: Option<PanelReader>,
}

impl Chain {
    fn new(rig: Rig, map: PanelMap) -> Chain {
        let session = Arc::new(Mutex::new(rig));
        let heard = Arc::new(AtomicUsize::new(0));
        let (reader, writer) = std::io::pipe().expect("a pipe");
        let (play, count) = (Arc::clone(&session), Arc::clone(&heard));
        let reader = PanelReader::from_fd(
            reader.into_raw_fd(),
            map,
            move |event| {
                if !event.control.is_empty() {
                    play.lock().expect("the session").s.controller_control(&event.control, input(event.input));
                }
                count.fetch_add(1, SeqCst);
            },
            |_| {},
        );
        Chain { session, heard, writer, sent: 0, reader: Some(reader) }
    }

    /// Sends one message and waits until the sink has heard every one sent.
    fn put(&mut self, bytes: [u8; 4]) {
        self.writer.write_all(&bytes).expect("writes to the pipe");
        self.sent += 1;
        let until = Instant::now() + Duration::from_secs(5);
        while self.heard.load(SeqCst) < self.sent {
            assert!(Instant::now() < until, "message {} not heard", self.sent);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Rig) -> R) -> R {
        f(&mut self.session.lock().expect("the session"))
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        self.reader.take();
    }
}

fn shipped_map() -> PanelMap {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../devices/roland-fantom0/panels/fantom-07.json");
    PanelMap::parse(&std::fs::read_to_string(path).expect("reads the shipped map")).expect("parses the shipped map")
}

fn group(kind: &str, count: u32) -> ControlGroup {
    ControlGroup { kind: kind.into(), count, ..ControlGroup::default() }
}

/// Two faders on the parts' levels, a knob (an encoder) on A's gain, the zone buttons on the parts' mutes.
#[test]
fn the_panels_faders_encoder_and_buttons_play_a_session_within_one_block() {
    let Some(fixture) = fixture() else { return };
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut rig, home) = rig("session");
    let s = &mut rig.s;
    let a = s.add("a", &fixture, "org.kick.test.synth").expect("adds a");
    let b = s.add("b", &fixture, "org.kick.test.synth").expect("adds b");
    s.set_parameter(a, 7, 0.5).expect("sets a");
    s.set_parameter(b, 7, 0.25).expect("sets b");
    let (pa, pb) = (s.add_part("A", PartInput::default(), None).expect("part A"), s.add_part("B", PartInput::default(), None).expect("part B"));
    s.insert_into_part(pa, 0, a, Default::default()).expect("a in A");
    s.insert_into_part(pb, 0, b, Default::default()).expect("b in B");
    s.commit().expect("commits");
    s.assign("knob:1", Assignment { kind: AssignmentKind::Parameter, node: a, param: 7, id: 0 }, 0, false).expect("assigns the knob");
    let knobs = ControlGroup { paged: true, ..group("knobs", 1) };
    s.set_controllers(vec![group("faders", 2), knobs, group("buttons", 2)], Vec::new()).expect("controllers");
    s.service().expect("service");
    s.note(true, 60, 1.0, 0).expect("a note");
    render(&mut rig);
    render(&mut rig);
    assert!(near(f64::from(render(&mut rig)[0]), 0.75), "both parts sound: A .5, B .25");

    let controls = r#"{"kind": "analog", "id": 3, "control": "fader:1"}, {"kind": "encoder", "id": 4, "control": "knob:1"},
        {"kind": "switch", "id": 5, "control": "button:101"}, {"kind": "analog", "id": 6, "control": "fader:2", "max": 500}"#;
    let mut chain = Chain::new(rig, PanelMap::parse(&map_json(controls)).expect("the test's map"));
    // Fader 1 (A's level) picked up at 1, then down to .4.
    chain.put(message(1, 3, 1000));
    chain.put(message(1, 3, 400));
    let heard = chain.with(|r| f64::from(render(r)[0]));
    assert!(near(heard, 0.5 * 0.4 + 0.25), "fader 1 moves A's level within one block: {heard}");
    chain.with(|r| {
        r.s.service().expect("service");
        assert!(near(r.s.parts()[0].level, 0.4), "and the control thread brings the model up to date");
        assert_eq!(r.s.controller_state().touched, "fader:1", "the control moved last, for learn");
    });
    // Knob 1, an encoder, on A's gain: ten steps of .01 up.
    chain.put([0x80, 4, 10, 0]);
    chain.with(|r| {
        r.s.service().expect("service");
        let info = r.s.find_parameter(a, 7).expect("the parameter");
        let at = (r.s.parameter(a, 7).expect("the value") - info.minimum) / (info.maximum - info.minimum);
        assert!(near(at, 0.6), "an encoder steps its parameter from where it is: {at}");
    });
    // Zone button 1: a press mutes A, its release does nothing, the next press unmutes it.
    let level = chain.with(|r| f64::from(render(r)[0]));
    chain.put(message(2, 5, 0));
    chain.put(message(3, 5, 0));
    let muted = chain.with(|r| f64::from(render(r)[0]));
    assert!(near(muted, 0.25), "a press mutes A within one block: {muted}");
    chain.with(|r| r.s.service().expect("service"));
    chain.put(message(2, 5, 0));
    let unmuted = chain.with(|r| f64::from(render(r)[0]));
    assert!(near(unmuted, level), "the next press unmutes it: {unmuted} against {level}");
    // A fixed control's name plays nothing through the controller layer.
    assert!(!chain.with(|r| r.s.controller_control("enter", ControlInput { kind: ControlInputKind::Switch, value: 1.0 })), "a fixed control's name plays nothing");
    drop(chain);
    let _ = std::fs::remove_dir_all(home);
}

/// The HOLD jack as the unit sends it (analog 2, a ramp of 0 to 127 steps when pressed): the shipped map into a Session whose profile group makes it
/// sustain. A part that receives sustain holds the released key while it is down; a part set to none does not.
#[test]
fn the_hold_jack_holds_a_released_key_on_the_part_that_takes_sustain() {
    let Some(fixture) = fixture() else { return };
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut rig, home) = rig("hold");
    let s = &mut rig.s;
    let a = s.add("a", &fixture, "org.kick.test.midi").expect("adds a");
    let b = s.add("b", &fixture, "org.kick.test.midi").expect("adds b");
    s.set_parameter(a, 7, 0.5).expect("sets a");
    s.set_parameter(b, 7, 0.25).expect("sets b");
    let (pa, pb) = (s.add_part("A", PartInput::default(), None).expect("part A"), s.add_part("B", PartInput::default(), None).expect("part B"));
    s.insert_into_part(pa, 0, a, Default::default()).expect("a in A");
    s.insert_into_part(pb, 0, b, Default::default()).expect("b in B");
    s.commit().expect("commits");
    let input = PartInput { pedals: pedals_from(&[("sustain".into(), "none".into())]).expect("a pedal class"), ..PartInput::default() };
    s.set_part_input(pb, input).expect("B takes no sustain");
    s.commit().expect("commits");
    s.set_controllers(vec![ControlGroup { kind: "footswitches".into(), count: 1, functions: vec!["sustain".into()], ..ControlGroup::default() }], Vec::new()).expect("controllers");
    s.service().expect("service");
    let mut chain = Chain::new(rig, shipped_map());
    let jack = |chain: &mut Chain, value: u16| chain.put([0x84, 2, ((value >> 7) << 2) as u8, (value & 0x7F) as u8]);
    for value in [4, 8, 9, 12, 62, 79, 99, 113, 120, 123, 125, 126, 127] {
        jack(&mut chain, value); // pressed, as dumped on the unit
    }
    chain.with(|r| {
        r.s.service().expect("service");
        r.s.note(true, 60, 1.0, 0).expect("a key down");
        render(r);
        r.s.note(false, 60, 0.0, 0).expect("and up");
        render(r);
        render(r);
        let held = f64::from(render(r)[0]);
        assert!(near(held, 0.5), "the jack pressed holds the key on the part that takes sustain, not the one set to none: {held}");
    });
    for value in [41, 21, 0] {
        jack(&mut chain, value);
    }
    chain.with(|r| {
        r.s.service().expect("service");
        render(r);
        let let_go = f64::from(render(r)[0]);
        assert!(near(let_go, 0.0), "the jack up lets it go: {let_go}");
    });
    drop(chain);
    let _ = std::fs::remove_dir_all(home);
}

/// The pitch wheel and the lever as the unit sends them (analog 5 and 7; 0 to 1023, 512 at rest): the shipped map into a Session whose wheel
/// and lever groups are the profile's. The fixture (KICK_FIXTURE_WHEELS) plays the bend it hears on its left channel and CC 1 on its right.
/// The ends are 0 and 16383, the rest is exactly 8192, and the spring returns there.
#[test]
fn the_wheel_and_the_lever_bend_from_0_to_16383_and_rest_at_exactly_8192() {
    let Some(fixture) = fixture() else { return };
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    std::env::set_var("KICK_FIXTURE_WHEELS", "1");
    let (mut rig, home) = rig("lever");
    let s = &mut rig.s;
    let a = s.add("a", &fixture, "org.kick.test.midi").expect("adds a");
    let pa = s.add_part("A", PartInput::default(), None).expect("part A");
    s.insert_into_part(pa, 0, a, Default::default()).expect("a in A");
    s.commit().expect("commits");
    let wheels = |functions: &[&str], rest: &[f64]| ControlGroup { functions: functions.iter().map(|f| (*f).into()).collect(), rest: rest.to_vec(), ..group("wheels", 1) };
    let lever = ControlGroup { follows: vec!["wheel:1".into(), "wheel:2".into()], rest: vec![0.5, 0.0], ..group("lever", 2) };
    s.set_controllers(vec![wheels(&["pitchBend"], &[0.5]), wheels(&["modulation"], &[]), lever], Vec::new()).expect("controllers");
    s.service().expect("service");
    let mut chain = Chain::new(rig, shipped_map());
    let at = |chain: &mut Chain, id: u8, value: u16| {
        chain.put([0x84, id, ((value >> 7) << 2) as u8, (value & 0x7F) as u8]);
        chain.with(|r| {
            r.s.service().expect("service");
            render(r);
            render(r)
        })
    };
    let bend = |heard: [f32; 2]| (f64::from(heard[0]) * 16383.0).round() as i32;
    let cc = |heard: [f32; 2]| (f64::from(heard[1]) * 127.0).round() as i32;
    for (id, name) in [(5u8, "WHEEL1"), (7, "the lever")] {
        assert_eq!(bend(at(&mut chain, id, 512)), 8192, "{name} at rest (512 of 1023) is a bend of exactly 8192");
        assert_eq!(bend(at(&mut chain, id, 0)), 0, "{name} left is a bend of 0");
        assert_eq!(bend(at(&mut chain, id, 512)), 8192, "{name} springs back to exactly 8192");
        assert_eq!(bend(at(&mut chain, id, 1023)), 16383, "{name} right is a bend of 16383");
        assert_eq!(bend(at(&mut chain, id, 509)), 8192, "{name} rests a few steps off the middle at 8192");
        at(&mut chain, id, 512);
        let partway = bend(at(&mut chain, id, 800));
        assert!(partway > 8192 && partway < 16383, "{name} between rest and the end bends partway: {partway}");
        assert_eq!(bend(at(&mut chain, id, 512)), 8192, "and back");
    }
    // Modulation: WHEEL2 is inverted in the map (its raw value is 1023 less the position).
    assert_eq!(cc(at(&mut chain, 6, 511)), 64, "WHEEL2 halfway sets CC 1 halfway");
    assert_eq!(cc(at(&mut chain, 8, 307)), 64, "the lever pushed to 0.3 changes nothing");
    at(&mut chain, 8, 512);
    let past = cc(at(&mut chain, 8, 800));
    assert!((past - 99).abs() <= 1, "pushed past the wheel's value it takes over and follows: {past}");
    assert_eq!(cc(at(&mut chain, 8, 0)), 0, "released to 0, the value is 0 though the wheel is still at 0.5");
    assert_eq!(cc(at(&mut chain, 6, 493)), 66, "the wheel nudged takes over at once");
    assert_eq!(cc(at(&mut chain, 6, 0)), 127, "WHEEL2 at the top (raw 0) is CC 1 at 127");
    assert_eq!(cc(at(&mut chain, 6, 1023)), 0, "WHEEL2 at the bottom (raw 1023) is CC 1 at 0");
    assert_eq!(cc(at(&mut chain, 8, 1023)), 127, "the lever alone reaches CC 1 at 127");
    assert_eq!(chain.with(|r| r.s.controller_state().touched), "lever:2", "and controllers.get names it by its own id");
    drop(chain);
    std::env::remove_var("KICK_FIXTURE_WHEELS");
    let _ = std::fs::remove_dir_all(home);
}
