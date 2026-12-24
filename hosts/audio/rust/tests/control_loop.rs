// SPDX-License-Identifier: AGPL-3.0-or-later
//
// ControlLoop against the C++ one. Deterministic zero-tick scenarios are compared with its recorded answers
// (tests/recorded/control_loop.txt); bounded thread tests cover an actual wake and stall recovery.
use oscairn_audio_host::control_loop::ControlLoop;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/control_loop.txt"));

fn run_oracle() -> String {
    CPP.text("")
}

fn scenario(ticks: usize, wakes: usize, tick: Duration) -> String {
    let control = ControlLoop::new();
    for _ in 0..wakes {
        control.wake();
    }
    let completed = Cell::new(0usize);
    let trace = RefCell::new(String::new());
    control.run(
        || completed.get() >= ticks,
        tick,
        || trace.borrow_mut().push('w'),
        || {
            trace.borrow_mut().push('t');
            completed.set(completed.get() + 1);
        },
    );
    trace.into_inner()
}

#[test]
fn callback_sequences_match_the_cpp() {
    let expected = format!(
        "idle {}\ncoalesced {}\npositive {}\ndone {}\n",
        scenario(3, 0, Duration::ZERO),
        scenario(2, 3, Duration::ZERO),
        scenario(2, 0, Duration::from_millis(1)),
        scenario(0, 0, Duration::ZERO)
    );
    assert_eq!(expected, run_oracle(), "control loop differential");
}

#[test]
fn a_wake_from_another_thread_interrupts_the_wait() {
    let control = Arc::new(ControlLoop::new());
    let done = Arc::new(AtomicBool::new(false));
    let woke = Arc::new(AtomicBool::new(false));
    let thread_control = control.clone();
    let thread_done = done.clone();
    let wake_done = done.clone();
    let tick_done = done.clone();
    let thread_woke = woke.clone();
    let handle = std::thread::spawn(move || {
        thread_control.run(
            || thread_done.load(Ordering::SeqCst),
            Duration::from_millis(100),
            || {
                thread_woke.store(true, Ordering::SeqCst);
                wake_done.store(true, Ordering::SeqCst);
            },
            || tick_done.store(true, Ordering::SeqCst),
        );
    });
    std::thread::sleep(Duration::from_millis(10));
    control.wake();
    handle.join().expect("control thread joins");
    assert!(woke.load(Ordering::SeqCst), "the wake callback did not run");
}

#[test]
fn zero_and_extreme_ticks_do_not_panic() {
    let control = ControlLoop::new();
    let completed = Cell::new(0usize);
    control.run(|| completed.get() >= 2, Duration::ZERO, || panic!("unexpected wake"), || completed.set(completed.get() + 1));
    assert_eq!(completed.get(), 2);
    let completed = Cell::new(0usize);
    control.run(|| completed.get() >= 1, Duration::MAX, || panic!("unexpected wake"), || completed.set(completed.get() + 1));
    assert_eq!(completed.get(), 1);
    let called = Cell::new(false);
    control.run(|| true, Duration::ZERO, || called.set(true), || called.set(true));
    assert!(!called.get());
}

#[test]
fn a_stall_skips_ahead_instead_of_bursting_ticks() {
    let control = ControlLoop::new();
    let completed = Cell::new(0usize);
    let first_end = Cell::new(None);
    let second_start = Cell::new(None);
    control.run(
        || completed.get() >= 2,
        Duration::from_millis(5),
        || {},
        || {
            completed.set(completed.get() + 1);
            if completed.get() == 1 {
                std::thread::sleep(Duration::from_millis(50));
                first_end.set(Some(Instant::now()));
            } else {
                second_start.set(Some(Instant::now()));
            }
        },
    );
    assert_eq!(completed.get(), 2);
    let gap = second_start.get().expect("second tick").duration_since(first_end.get().expect("first tick ended"));
    assert!(gap >= Duration::from_millis(2), "ticks burst after a stall: {gap:?}");
}
