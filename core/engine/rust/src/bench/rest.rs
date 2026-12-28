// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-rest-bench: the engine thread's cost per block at rest (the owner's figure: a feature not acting costs nothing
//! measurable): PARTS instruments (the voice fixture, oscairn.voice-budget on) each through an insert, chain placement,
//! nothing played; with `warm`, one more instrument loaded and released from the graph, held as Session keeps an instance
//! warm (RFC 0021). Prints the engine thread's CPU time per block (mean, p50) and its user time alone (the kernel's
//! hand-offs left out: steadier), and the syscalls and context switches per block (macOS: the task's, at rest nearly all
//! the engine thread's hand-offs; Linux: the thread's context switches). A Mac's times are bimodal (P and E cores): compare
//! two builds by alternating runs, by their minimum; for counts that do not move run it under callgrind
//! (docs/developer-guide.md).
//!   oscairn-rest-bench WORKER VOICE_FIXTURE.clap [PARTS] [SECONDS] [warm]

use super::measure::*;
use crate::graph::{Graph, GRAPH_INPUT, GRAPH_OUTPUT};
use crate::{placement_groups, placement_policy, set_placement_policy, PlacementScope};
use std::ffi::c_int;

/// The process's syscalls (-1 where the system does not count them) and context switches, and this thread's user time in us.
#[derive(Clone, Copy, Default)]
struct Counts {
    syscalls: f64,
    switches: f64,
    user: f64,
}
#[cfg(target_vendor = "apple")]
fn counts() -> Counts {
    extern "C" {
        static mach_task_self_: u32;
        fn mach_thread_self() -> u32;
        fn mach_port_deallocate(task: u32, name: u32) -> c_int;
        fn task_info(task: u32, flavor: u32, info: *mut c_int, count: *mut u32) -> c_int;
        fn thread_info(thread: u32, flavor: u32, info: *mut c_int, count: *mut u32) -> c_int;
    }
    // task_events_info: faults, pageins, cow_faults, messages sent and received, Mach and Unix syscalls, csw.
    // thread_basic_info: user time (seconds, microseconds), system time, cpu_usage, policy, three states, sleep_time.
    let (mut e, mut t) = ([0 as c_int; 8], [0 as c_int; 10]);
    // SAFETY: TASK_EVENTS_INFO (2) and THREAD_BASIC_INFO (3), each into its size in ints; the thread's port let go.
    unsafe {
        task_info(mach_task_self_, 2, e.as_mut_ptr(), &mut 8);
        let this = mach_thread_self();
        thread_info(this, 3, t.as_mut_ptr(), &mut 10);
        mach_port_deallocate(mach_task_self_, this);
    }
    Counts { syscalls: f64::from(e[5]) + f64::from(e[6]), switches: f64::from(e[7]), user: f64::from(t[0]) * 1e6 + f64::from(t[1]) }
}
#[cfg(target_os = "linux")]
fn counts() -> Counts {
    extern "C" {
        fn getrusage(who: c_int, usage: *mut [i64; 18]) -> c_int;
    }
    let mut u = [0i64; 18]; // two timevals (user, system), then fourteen longs, the last two the context switches
    // SAFETY: RUSAGE_THREAD (1), our struct.
    unsafe { getrusage(1, &mut u) };
    Counts { syscalls: -1.0, switches: (u[16] + u[17]) as f64, user: u[0] as f64 * 1e6 + u[1] as f64 }
}

pub fn run_main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let [_, worker, plugin, rest @ ..] = args.as_slice() else {
        return Err("usage: oscairn-rest-bench WORKER VOICE_FIXTURE.clap [PARTS] [SECONDS] [warm]".into());
    };
    let parts: u32 = rest.first().map_or(Ok(5), |n| n.parse()).ok().filter(|n| (1..=15).contains(n)).ok_or("PARTS is 1 to 15")?;
    let seconds: f64 = rest.get(1).map_or(Ok(5.0), |s| s.parse()).ok().filter(|s| *s > 0.0).ok_or("SECONDS is a number above 0")?;
    let warm = rest.get(2).is_some_and(|a| a == "warm");
    let mut policy = placement_policy();
    (policy.worker, policy.chain) = (worker.clone(), true);
    set_placement_policy(policy);
    std::env::set_var("OSCAIRN_FIXTURE_VOICE_US", "2");
    std::env::set_var("OSCAIRN_FIXTURE_EFFECT_US", "5");

    let refused = |e: crate::graph::Refused| e.0.to_owned();
    let (mut g, mut audio) = Graph::new(RATE, FRAMES).map_err(refused)?;
    let (mut names, mut wires) = (Vec::new(), Vec::new());
    for p in 0..=parts {
        names.extend([format!("synth{p}"), format!("insert{p}")]);
        wires.push((format!("synth{p}"), format!("insert{p}")));
    }
    let groups = placement_groups(&names, &wires, "rest/");
    let mut kept = None;
    let mut played = Vec::new();
    for p in 0..parts + u32::from(warm) {
        let mut add = |name: String, id: &str| {
            let _scope = PlacementScope::new(groups.get(&name).cloned().unwrap_or_default());
            g.add(plugin, id)
        };
        std::env::set_var("OSCAIRN_FIXTURE_VOICE_BUDGET", "1");
        let synth = add(format!("synth{p}"), "")?;
        std::env::remove_var("OSCAIRN_FIXTURE_VOICE_BUDGET");
        let insert = add(format!("insert{p}"), "org.oscairn.test.costly-effect")?;
        g.connect_notes(GRAPH_INPUT, synth, &[channel_zone(p, 0)]).map_err(refused)?;
        connect(&mut g, synth, insert, 1.0)?;
        connect(&mut g, insert, GRAPH_OUTPUT, 1.0)?;
        if p == parts {
            // The one kept warm: loaded, out of the plan.
            g.commit(false).map_err(refused)?;
            kept = g.release(synth);
            g.remove(insert);
        } else {
            played.extend([synth, insert]);
        }
    }
    g.commit(false).map_err(refused)?;
    g.set_voice_budget(-1.0);

    let blocks = (seconds * RATE / f64::from(FRAMES)) as u32;
    let run = || {
        make_realtime(period(RATE, FRAMES));
        let mut out = [vec![0.0; FRAMES as usize], vec![0.0; FRAMES as usize]];
        let mut pace = Pace::new(period(RATE, FRAMES));
        for _ in 0..800 {
            block(&mut audio, &[], &mut out, &[]);
            pace.wait();
        }
        let mut cpus = Vec::with_capacity(blocks as usize);
        let from = counts();
        for _ in 0..blocks {
            cpus.push(block(&mut audio, &[], &mut out, &[]).1);
            pace.wait();
        }
        (from, counts(), cpus)
    };
    let (from, to, cpus) = std::thread::scope(|s| s.spawn(run).join()).map_err(|_| "the audio thread panicked")?;
    let n = cpus.len().max(1) as f64;
    let mean = cpus.iter().sum::<f64>() / n;
    let cpus = sorted(cpus);
    println!(
        "{parts} parts{}, {} processes; engine thread CPU us/block mean {mean:.2} p50 {:.2}, user {:.2}; per block: syscalls {:.2}, context switches {:.2}; blocks missed {}",
        if warm { " + 1 kept warm" } else { "" },
        plugin_processes().len(),
        cpus.get(cpus.len() / 2).copied().unwrap_or(0.0),
        (to.user - from.user) / n,
        if to.syscalls < 0.0 { -1.0 } else { (to.syscalls - from.syscalls) / n },
        (to.switches - from.switches) / n,
        missed(&g, played)
    );
    drop(kept);
    Ok(())
}
