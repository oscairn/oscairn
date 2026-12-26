// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_sleep.cpp on the Rust engine's Graph (RFC 0045, sleeping plugins), run by worker_sleep.rs, worker_sleep_disabled.rs and
//! worker_sleep_off.rs, one for each way OSCAIRN_WORKER_REST can be (the engine reads it once, so each is a process of its own): a
//! plugin in a worker that says it is asleep (CLAP_PROCESS_SLEEP) is not called while nothing comes for it, and is called on the
//! very block something does: a note, a host command, a panic, the plugin's own request_process or request_flush; with native
//! sound contexts, a select and a choke_retiring. New voice limits do not wake it. engine.timing's counts (calledBlocks,
//! restedBlocks) say which blocks were which, and its steady time goes on through the blocks it slept. A plugin taking the beat and
//! harmony (the follower fixture, asleep after every block as an idle arpeggiator) rests too: the beat alone does not wake it, the
//! transport starting does, and it gets the free-running beat's position then. With OSCAIRN_WORKER_REST=0 every worker is called
//! every block instead, and its host still leaves a plugin asleep uncalled for the beat alone. With "disabled", a worker any note
//! can reach is called every block too, and one whose every note connection is off (draining) rests: a note in the very block its
//! connection comes back on is played, the worker called on that block.
use crate::common::*;
use oscairn_engine_core::Event;

const FRAMES: usize = 64;
const RATE: f64 = 48000.0;
/// WorkerHost's hold: a plugin asleep is still called for this many blocks in a row before it rests.
const HOLD: usize = 192;

type Pair = (u64, u64);
fn event_bytes<T>(v: &T) -> Event {
    const { assert!(size_of::<T>() <= 64) };
    let mut e = Event::default();
    // SAFETY: T is plain old data of at most 64 bytes, and the event holds that many.
    #[allow(unsafe_code)]
    unsafe {
        std::ptr::copy_nonoverlapping(std::ptr::from_ref(v).cast::<u8>(), e.0.as_mut_ptr(), size_of::<T>());
    }
    e
}

struct Node {
    g: GraphRig,
    n: u32,
    blocks: i64, // played so far
}
impl Node {
    fn new(path: &str, id: &str, notes: bool) -> Res<Node> {
        let mut g = GraphRig::new(RATE, FRAMES as u32)?;
        // Offline, as the C++ test loaded them: the extra block, which a live load may use, counts no called blocks.
        let plugin = oscairn_engine_core::load_in_worker(&oscairn_engine_core::placement_policy(), path, id, RATE, FRAMES as u32, true, 0, None).map_err(|f| f.message)?;
        let n = g.graph.add_host(std::sync::Arc::new(oscairn_engine_core::pool::Host::direct(oscairn_engine_core::plugin::Plugin::Worker(Box::new(plugin)))))?;
        if notes {
            g.feed(n, None)?;
        }
        if g.graph.node(n).is_some_and(|h| h.audio_outputs > 0) {
            g.wire(n, 0xFFFF_FFFF)?; // the recording fixture has no audio
        }
        g.commit()?;
        Ok(Node { g, n, blocks: 0 })
    }
    fn host(&self) -> std::sync::Arc<oscairn_engine_core::pool::Host> {
        self.g.graph.node(self.n).expect("the node is there").host.clone()
    }
    /// One block with `events`: the blocks the worker was called and the blocks it rested.
    fn block(&mut self, events: &[Event]) -> (Pair, Vec<f32>, Vec<f32>) {
        let before = self.host().worker_statistics();
        let (_, l, r) = self.g.block(FRAMES, events);
        self.blocks += 1;
        self.g.graph.service();
        let after = self.host().worker_statistics();
        ((after.calledBlocks - before.calledBlocks, after.restedBlocks - before.restedBlocks), l, r)
    }
}

pub fn run(mode: &str) -> Res {
    let Some([worker, fixture, snapshots, follower, recorder]) =
        fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_SNAPSHOTS", "OSCAIRN_TEST_FOLLOWER", "OSCAIRN_TEST_RECORDER"])
    else {
        return Ok(());
    };
    let _home = Home::new(&format!("worker-sleep-{mode}"))?;
    fixture_env("OSCAIRN_WORKER_REST", if mode.is_empty() { None } else { Some(mode) });
    place(&worker, 0);
    let (resting, disabled) = (mode != "0" && mode != "disabled", mode == "disabled");
    // A block it slept through: rested, or with resting off (or its node playable) called (its host leaving the plugin uncalled).
    let slept = |b: Pair| if resting { b == (0, 1) } else { b == (1, 0) };
    let after = |node: &mut Node| {
        for _ in 0..HOLD {
            node.block(&[]);
        }
        node.block(&[]).0
    };
    let note = |on: bool, key: i16| Event::note(on, key, 1.0, 0, 0, 0);

    {
        let mut node = Node::new(&fixture, "org.kick.test.sleep", true)?;
        assert_eq!(node.block(&[]).0 .0, 1, "its first block is called (it has not slept yet)");
        assert!(node.host().asleep(), "silent, it says it is asleep");
        assert!(!resting || node.block(&[]).0 .0 == 1, "asleep a moment ago, it is still called (the hold)");
        for _ in 0..HOLD {
            node.block(&[]);
        }
        let mut rested = 0;
        let (mut l, mut r) = (Vec::new(), Vec::new());
        for _ in 0..20 {
            let (b, bl, br) = node.block(&[]);
            rested += u32::from(slept(b));
            (l, r) = (bl, br);
        }
        assert_eq!(rested, 20, "asleep with nothing for it: {rested} of 20 blocks slept through");
        assert!(l[0] == 0.0 && r[FRAMES - 1] == 0.0, "its outputs are silence");
        let (woke, l, _) = node.block(&[note(true, 60)]);
        assert_eq!(woke, (1, 0), "a note wakes it on that very block");
        assert!(!node.host().asleep() && l[0] != 0.0, "and it sounds");
        node.block(&[note(false, 60)]);
        for _ in 0..3 {
            node.block(&[]);
        }
        assert!(node.host().asleep() && slept(after(&mut node)), "let go, it sleeps again");
        // A host command (a parameter set) reaching the plugin wakes it for the next block, as in the engine's process.
        let mut v: clap_sys::events::clap_event_param_value = unsafe_zeroed();
        v.header = clap_sys::events::clap_event_header {
            size: size_of::<clap_sys::events::clap_event_param_value>() as u32,
            time: 0,
            space_id: clap_sys::events::CLAP_CORE_EVENT_SPACE_ID,
            type_: clap_sys::events::CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        };
        (v.param_id, v.note_id, v.port_index, v.channel, v.key, v.value) = (7, -1, -1, -1, -1, 0.3);
        assert!(node.host().send_event(&event_bytes(&v)), "the command is taken");
        assert_eq!(node.block(&[]).0 .0, 1, "a host command wakes it on the next block");
        assert!(slept(after(&mut node)), "then it sleeps again");
        node.host().panic();
        assert_eq!(node.block(&[]).0 .0, 1, "a panic wakes it on the next block");
        assert!(slept(after(&mut node)), "and after it, asleep again");
        // Its steady time went on through the blocks it slept: the worker took them as its own idle blocks, told with the next
        // block it was called for.
        node.block(&[note(true, 62)]);
        let s = node.host().worker_statistics();
        assert!(s.idleBlocks >= s.restedBlocks && s.idleBlocks >= 20, "the blocks slept through count as the plugin's idle blocks: {} of {}", s.idleBlocks, s.restedBlocks);
    }
    // A select (an accepted one) and a queued choke_retiring reaching a plugin asleep wake it for the next block.
    {
        let mut node = Node::new(&snapshots, "org.oscairn.example.sound-snapshots", true)?;
        let host = node.host();
        assert!(host.sound_context_capacity() > 0 && host.rings_out(), "the example has sound contexts and ring-out");
        let prepare = |name: &str| host.prepare_sound(name, &[], "", "", "", "", "").map_err(|f| f.message);
        let (a, b) = (prepare("A")?, prepare("B")?);
        assert!(host.select_sound(a, -1).map_err(|f| f.message)?, "A selected");
        for _ in 0..3 {
            node.block(&[]);
        }
        assert!(host.asleep() && slept(after(&mut node)), "idle, the example sleeps and is not called");
        assert!(host.select_sound(b, -1).map_err(|f| f.message)?, "B selected");
        assert_eq!(node.block(&[]).0 .0, 1, "a select wakes it on the next block");
        assert!(slept(after(&mut node)), "then it sleeps again");
        assert!(host.choke_retiring(), "choke_retiring queued");
        assert_eq!(node.block(&[]).0 .0, 1, "a choke_retiring wakes it on the next block");
        assert!(slept(after(&mut node)), "and it sleeps again");
    }
    // A plugin asleep that asks for a block itself gets it, by request_process and by request_flush; one given new voice limits
    // sleeps on, and is called again with the next thing that does wake it.
    for ask in ["request_process", "request_flush", "set_limits"] {
        let limits = ask == "set_limits";
        fixture_env("KICK_FIXTURE_SELF_WAKE", Some(if ask == "request_flush" { "flush" } else { "process" })); // the worker inherits it
        let mut node = if limits { Node::new(&recorder, "org.oscairn.test.recorder", true)? } else { Node::new(&fixture, "org.kick.test.sleep", true)? };
        fixture_env("KICK_FIXTURE_SELF_WAKE", None);
        let mut idle = 0u64; // whether its host left it uncalled in the last block; a rested worker's count follows at its next call
        let mut step = |node: &mut Node| {
            let before = node.host().worker_statistics();
            let (b, l, _) = node.block(&[]);
            idle = node.host().worker_statistics().idleBlocks - before.idleBlocks;
            (b, l, idle)
        };
        for _ in 0..3 {
            step(&mut node);
        }
        let uncalled = |idle: u64, n: u64| resting || idle == n;
        let mut quiet = || -> (Pair, u64) {
            for _ in 0..HOLD {
                step(&mut node);
            }
            let (b, _, i) = step(&mut node);
            (b, i)
        };
        let (b, i) = quiet();
        assert!(node.host().asleep() && slept(b) && uncalled(i, 1), "idle, it sleeps and is not called, before {ask}");
        if limits {
            assert!(node.host().voice_budget(), "the recorder takes voice limits");
            node.host().set_voice_limits(3, &[]);
            let (b, _, i) = step(&mut node);
            assert!(slept(b) && uncalled(i, 1), "new voice limits do not wake it");
            node.host().panic();
            let (b, _, i) = step(&mut node);
            assert!(b.0 == 1 && uncalled(i, 0), "a panic after them does");
        } else {
            node.host().parameter_text(7, 0.5);
            let (b, l, i) = step(&mut node);
            assert!(b.0 == 1 && uncalled(i, 0) && l[0] == 0.25, "{ask} wakes it on the next block, and it sounds");
            let (b, i) = {
                for _ in 0..HOLD {
                    step(&mut node);
                }
                let (b, _, i) = step(&mut node);
                (b, i)
            };
            assert!(slept(b) && uncalled(i, 1), "then it sleeps again, after {ask}");
        }
    }
    // The beat and harmony wake no plugin asleep: the follower, asleep after every block, is not called for the beat alone (its
    // outputs silence), and the transport starting wakes it with the free-running beat's position at that block.
    {
        fixture_env("OSCAIRN_FOLLOWER_SLEEPS", Some("1")); // the worker inherits it
        let mut node = Node::new(&follower, "org.oscairn.test.follower", false)?;
        node.g.transport.set_playing(false);
        let block = |node: &mut Node| node.block(&[]).0;
        let first = block(&mut node);
        assert!(first.0 == 1 && node.host().asleep(), "the follower is called first and says it is asleep");
        for _ in 0..HOLD {
            block(&mut node);
        }
        let (mut rested, mut silent) = (0, true);
        for _ in 0..20 {
            rested += u32::from(slept(block(&mut node)));
            silent = silent && node.g.audio.audio_output(node.n, 2, FRAMES as u32).is_some_and(|o| o[0] == 0.0);
        }
        assert!(rested == 20 && silent, "a beat every block does not wake it: {rested} of 20 blocks slept through");
        node.g.transport.set_playing(true);
        let beat_at = (node.blocks * FRAMES as i64) as f64 * 2.0 / RATE; // 120 BPM from the graph's start
        assert_eq!(block(&mut node).0, 1, "the transport starting wakes it");
        let heard = node.g.audio.audio_output(node.n, 2, FRAMES as u32).map_or(f32::NAN, |o| o[0]);
        assert!((f64::from(heard) - beat_at).abs() < 1e-3, "with the free-running beat's position: {heard} against {beat_at}");
        fixture_env("OSCAIRN_FOLLOWER_SLEEPS", None);
    }
    // The policy's own case (disabled): the instrument's note connection off (draining, as a part a scene switches off), so no note
    // can reach it; it rests. Turned back on, with a note in that very block: called on it, and it sounds.
    if disabled {
        let mut node = Node::new(&fixture, "org.kick.test.sleep", true)?;
        let mut rested = 0;
        for _ in 0..HOLD + 20 {
            rested += node.block(&[]).0 .1;
        }
        assert_eq!(rested, 0, "playable, it is never rested: {rested}");
        node.g.graph.set_draining(oscairn_engine_core::graph::GRAPH_INPUT, node.n, true);
        node.g.commit()?;
        rested = 0;
        for _ in 0..HOLD + 20 {
            rested += node.block(&[]).0 .1;
        }
        assert!(rested >= 19, "its note connection off, it rests after the hold: {rested}");
        node.g.graph.set_draining(oscairn_engine_core::graph::GRAPH_INPUT, node.n, false);
        node.g.commit()?;
        let (b, l, _) = node.block(&[note(true, 60)]);
        assert!(b == (1, 0) && l[0] != 0.0, "back on with a note in the same block: called on it, and it sounds");
        let s = node.host().worker_statistics();
        assert_eq!(s.lateBlocks + s.silentBlocks, 0, "no block lost");
    }
    fixture_env("OSCAIRN_WORKER_REST", None);
    Ok(())
}

#[allow(unsafe_code)] // plain old data, all zeros valid
fn unsafe_zeroed<T>() -> T {
    // SAFETY: the caller's T is plain old data.
    unsafe { std::mem::zeroed() }
}
