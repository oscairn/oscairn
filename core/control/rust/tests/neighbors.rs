// SPDX-License-Identifier: AGPL-3.0-or-later
//! A setlist's neighbors prepared ahead (issue 475): what a switch does with those of the Performance before, which go first
//! when memory runs short, and what `performance.warmth` says of each meanwhile.
use oscairn_control::session::{ChainPlace, PartInput};

#[allow(clippy::duplicate_mod)] // each test program has its own
mod common;
use common::{block, fixtures, node, place, session, Home, Res, Rig, FRAMES};

/// Performances of one part each, whose instrument holds a state of its own.
fn setlist(home: &Home, path: &str, plugin: &str, names: &[&str]) -> Res<Vec<String>> {
    let mut saved = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let mut r = session(FRAMES)?;
        let part = r.add_part("Part", PartInput::default(), None)?;
        let n = r.add("instrument", path, plugin)?;
        r.insert_into_part(part, 0, n, ChainPlace::default())?;
        r.commit()?;
        let first = r.parameters(n)?.first().map(|p| (p.id, p.minimum, p.maximum)).ok_or("the fixture has parameters")?;
        r.set_parameter(n, first.0, first.1 + (first.2 - first.1) * (i + 1) as f64 / (names.len() + 1) as f64)?;
        block(&mut r, FRAMES)?;
        let file = home.path(name);
        r.save_performance(&file)?;
        saved.push(file);
    }
    Ok(saved)
}
/// The instances kept warm, neither playing nor in an entry prepared ahead.
fn kept(r: &mut Rig) -> usize {
    r.engine_timing(false).instances.iter().filter(|i| !i.in_use).count()
}

#[test]
fn a_switch_lets_the_neighbors_go_and_keeps_their_instances() -> Res {
    let Some([plugin]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("neighbors")?;
    place("", 0);
    let all = setlist(&home, &plugin, "org.kick.test.synth", &["a", "b", "c", "d", "e"])?;
    let [a, b, c, d, e] = all.as_slice() else { return Err("five were saved".into()) };
    let mut r = session(FRAMES)?;
    r.load_performance(a, false)?;
    block(&mut r, FRAMES)?;
    let ahead = [b.clone(), c.clone(), d.clone(), e.clone()];
    assert_eq!(r.prepare_performances(&ahead)?, [true; 4]);
    assert_eq!(r.performance_warmth(&all), [true; 5], "the open one and its neighbors");
    assert_eq!(kept(&mut r), 0);

    let loads = oscairn_clap_host::plugin_instances_loaded();
    // To the next: it opens as it was prepared, and the others, prepared for the Performance that was, go.
    r.load_performance(b, false)?;
    assert_eq!(oscairn_clap_host::plugin_instances_loaded(), loads, "it was prepared");
    assert_eq!(r.performance_warmth(&all), [false, true, false, false, false], "only the open one is ready");
    // Three neighbors' instances; the last Performance's own is warm once it rang out.
    assert_eq!(kept(&mut r), 3, "their instances stay loaded");
    assert_eq!(r.prepare_performances(&[c.clone(), d.clone(), e.clone()])?, [true; 3]);
    assert_eq!(oscairn_clap_host::plugin_instances_loaded(), loads, "prepared again without loading a plugin");
    assert_eq!(r.performance_warmth(&all), [false, true, true, true, true]);

    // A jump to a further one opens what was prepared of it; the committed next, not taken, goes like the others.
    r.load_performance(e, false)?;
    assert_eq!(oscairn_clap_host::plugin_instances_loaded(), loads);
    assert_eq!(r.performance_warmth(&all), [false, false, false, false, true]);
    assert!(!r.memory_state().next_prepared);

    // One that was not prepared, with no neighbor near it.
    r.load_performance(a, false)?;
    assert_eq!(r.performance_warmth(&all), [true, false, false, false, false]);
    Ok(())
}

#[test]
fn memory_pressure_gives_up_the_farthest_neighbor_first() -> Res {
    let Some([plugin]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("neighbors-pressure")?;
    place("", 0);
    let all = setlist(&home, &plugin, "org.kick.test.synth", &["a", "b", "c", "d"])?;
    let (first, ahead) = all.split_first().ok_or("four were saved")?;
    let mut r = session(FRAMES)?;
    r.load_performance(first, false)?;
    block(&mut r, FRAMES)?;
    assert_eq!(r.prepare_performances(ahead)?, [true; 3]);
    let playing = node(&r, "instrument")?;
    for left in [[true, true, true, false], [true, true, false, false], [true, false, false, false]] {
        assert!(r.memory_pressure(), "there was one to give up");
        assert_eq!(r.performance_warmth(&all), left);
    }
    assert!(!r.memory_pressure(), "nothing is left to give up");
    assert_eq!(node(&r, "instrument")?, playing, "the open Performance is never given up");
    assert_eq!(r.performance_warmth(std::slice::from_ref(first)), [true]);
    Ok(())
}

/// The plugins of entries prepared ahead get the main-thread calls they ask for: the fixture asks for one and sets a
/// timer as it starts, and counts both.
#[cfg(unix)] // the fixture is opened with dlopen
#[test]
#[allow(unsafe_code)] // the fixture's own exported counter
fn prepared_neighbors_get_their_main_thread_calls() -> Res {
    let Some([path]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("neighbors-service")?;
    place("", 0);
    let all = setlist(&home, &path, "org.kick.test.synth", &["a", "b", "c"])?;
    let file = std::ffi::CString::new(path).map_err(|e| e.to_string())?;
    // SAFETY: the fixture exports `int fixture_callback_calls()` (Fixture.cpp); its library stays loaded, never closed here.
    let calls: extern "C" fn() -> i32 = unsafe {
        let library = libc::dlopen(file.as_ptr(), libc::RTLD_NOW);
        assert!(!library.is_null());
        let symbol = libc::dlsym(library, c"fixture_callback_calls".as_ptr());
        assert!(!symbol.is_null());
        std::mem::transmute(symbol)
    };
    let mut r = session(FRAMES)?;
    let (first, ahead) = all.split_first().ok_or("three were saved")?;
    r.load_performance(first, false)?;
    for _ in 0..4 {
        block(&mut r, FRAMES)?;
    }
    let settle = |r: &mut Rig| -> Res<i32> {
        for _ in 0..2 {
            std::thread::sleep(std::time::Duration::from_millis(100)); // past the timer's period
            r.service()?;
        }
        Ok(calls())
    };
    let before = settle(&mut r)?;
    assert_eq!(r.prepare_performances(ahead)?, [true; 2]);
    assert_eq!(settle(&mut r)? - before, 4, "the next entry's two and the further one's two");
    Ok(())
}
