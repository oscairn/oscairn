// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0045's plugin groups through the Rust Session, as the C++ control-chain-placement and plugin-groups tests hold
//! them: three parts of an instrument and three effects, saved and opened under `chain` placement. Each instrument has
//! a worker of its own and each part's inserts share one; the second and third insert render in the first's round trip
//! (Graph::grouped). Every node was one engine group before (the plan put each in a wave of its own), so nothing
//! grouped and the parts rendered one after another: Sick tines took about three times the C++'s block.
//! Its own test binary: the placement policy is the process's.
use oscairn_control::session::{ChainPlace, NoteZone, PartInput, Session};
use std::collections::BTreeSet;
use std::path::PathBuf;

const PARTS: u8 = 3;
const INSERTS: u32 = 3;

#[test]
fn chain_inserts_render_in_one_round_trip() -> Result<(), String> {
    let var = |name: &str| std::env::var(name).ok().filter(|p| !p.is_empty());
    let (Some(instrument), Some(effect), Some(worker)) = (var("OSCAIRN_TEST_PLUGIN"), var("OSCAIRN_TEST_EFFECT"), var("OSCAIRN_VERSIONS_WORKER")) else {
        eprintln!("OSCAIRN_TEST_PLUGIN, OSCAIRN_TEST_EFFECT or OSCAIRN_VERSIONS_WORKER not set: skipped");
        return Ok(());
    };
    let home = std::env::temp_dir().join(format!("oscairn-plugin-groups-{}", std::process::id()));
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    std::env::set_var("OSCAIRN_DATA_HOME", &home);
    let file = home.join("chains").to_string_lossy().into_owned();
    let mut s = Session::new(48000.0, 128)?;
    let mut policy = s.placement_policy();
    (policy.worker, policy.hosts, policy.chain) = (worker.clone(), 0, true);
    s.set_placement_policy(policy);
    for p in 0..PARTS {
        let n = s.add(&format!("instrument {p}"), &instrument, "")?;
        let keys = PartInput { zones: vec![NoteZone { low_key: 32 * p, high_key: 32 * p + 31, ..NoteZone::default() }], ..PartInput::default() };
        let part = s.add_part(&format!("Part {p}"), keys, None)?;
        s.insert_into_part(part, 0, n, ChainPlace::default())?;
        for i in 0..INSERTS {
            let e = s.add(&format!("effect {p}-{i}"), &effect, "")?;
            s.insert_into_part(part, 1 + i, e, ChainPlace::default())?;
        }
        s.commit()?;
    }
    s.save_performance(&file)?;
    drop(s);

    let mut s = Session::new(48000.0, 128)?;
    // Plugins load only from installed builds: the test's, as bundled ones.
    let folders: BTreeSet<PathBuf> = [&instrument, &effect].iter().filter_map(|p| PathBuf::from(p).parent().map(PathBuf::from)).collect();
    s.set_bundled_plugins(folders.into_iter().collect());
    s.load_performance(&file, false)?;
    let t = s.engine_timing(false);
    let workers: BTreeSet<&str> = t.instances.iter().map(|i| i.worker.as_str()).collect();
    assert!(!workers.contains("engine"), "every plugin in a worker: {workers:?}");
    assert_eq!(workers.len(), 2 * usize::from(PARTS), "chain: each instrument alone and each part's inserts together");
    for p in 0..PARTS {
        let node = |name: String| s.node_id(&name).ok_or_else(|| format!("no node {name}"));
        let instrument_node = node(format!("instrument {p}"))?;
        let first_effect = node(format!("effect {p}-0"))?;
        assert!(!s.graph().grouped(instrument_node), "part {p}: the instrument heads no group");
        assert!(!s.graph().grouped(first_effect), "part {p}: the first insert heads its group");
        for i in 1..INSERTS {
            let effect_node = node(format!("effect {p}-{i}"))?;
            assert!(s.graph().grouped(effect_node), "part {p}: insert {i} renders in the first insert's round trip");
        }
    }
    drop(s);

    // Without `chain` (chain_placement.cpp's plugin placement): one worker process for each plugin.
    let mut s = Session::new(48000.0, 128)?;
    let mut policy = s.placement_policy();
    (policy.worker, policy.hosts, policy.chain) = (worker.clone(), 0, false);
    s.set_placement_policy(policy);
    let folders: BTreeSet<PathBuf> = [&instrument, &effect].iter().filter_map(|p| PathBuf::from(p).parent().map(PathBuf::from)).collect();
    s.set_bundled_plugins(folders.iter().cloned().collect());
    s.load_performance(&file, false)?;
    let t = s.engine_timing(false);
    let workers: BTreeSet<&str> = t.instances.iter().map(|i| i.worker.as_str()).collect();
    assert_eq!(workers.len(), usize::from(PARTS) * (1 + INSERTS as usize), "plugin: one worker for each of the plugins: {workers:?}");
    drop(s);

    // Three stacked parts of a plugin that can share an instance: saved with an instance each, an instance each and a worker
    // each when opened by default, one instance in one worker with OSCAIRN_SHARING=memory, under either placement.
    std::env::set_var("OSCAIRN_SHARING", "cpu");
    let stacked = home.join("stacked").to_string_lossy().into_owned();
    let mut t = Session::new(48000.0, 128)?;
    t.set_bundled_plugins(folders.iter().cloned().collect());
    for p in 0..PARTS {
        let part = t.add_part(&format!("Layer {p}"), PartInput::default(), None)?;
        let n = t.add(&format!("layer {p}"), &instrument, "")?;
        t.insert_into_part(part, 0, n, ChainPlace::default())?;
        t.commit()?;
    }
    t.save_performance(&stacked)?;
    drop(t);
    for chain in [true, false] {
        for bias in ["", "memory"] {
            if bias.is_empty() {
                std::env::remove_var("OSCAIRN_SHARING");
            } else {
                std::env::set_var("OSCAIRN_SHARING", bias);
            }
            let mut t = Session::new(48000.0, 128)?;
            let mut policy = t.placement_policy();
            (policy.worker, policy.hosts, policy.chain) = (worker.clone(), 0, chain);
            t.set_placement_policy(policy);
            t.set_bundled_plugins(folders.iter().cloned().collect());
            t.load_performance(&stacked, false)?;
            let timing = t.engine_timing(false);
            let w: BTreeSet<&str> = timing.instances.iter().map(|i| i.worker.as_str()).collect();
            let shared = t.graph().nodes().filter(|(_, n)| n.host.context_ref().is_some()).count();
            let want = if bias.is_empty() { usize::from(PARTS) } else { 1 };
            assert_eq!(
                (timing.instances.len(), w.len(), shared),
                (want, want, if bias.is_empty() { 0 } else { usize::from(PARTS) }),
                "OSCAIRN_SHARING={bias}, chain {chain}: instances, workers and nodes on a shared instance"
            );
        }
    }
    std::env::remove_var("OSCAIRN_SHARING");
    let _ = std::fs::remove_dir_all(&home);
    Ok(())
}
