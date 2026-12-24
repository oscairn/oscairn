// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The Worker's Rust port (core/lv2-host/rust/src/worker.rs) against the C++ class it replaced: the same script's
// results, recorded from the C++ (tests/recorded/worker.txt), every one compared.
//
// Offline the calls are synchronous, so every line is compared exactly. Online the worker thread's
// timing differs, so the comparison at each quiesce (it drains and joins) is the work calls in order
// and the responses emit delivered: the w lines and the r lines are compared as two sequences, and the
// rest (the statuses, the q and e lines, and the drops and errors printed right after a quiesce) as
// a third.

use oscairn_lv2_host::worker::{
    LV2_Worker_Interface, LV2_Worker_Respond_Function, LV2_Worker_Status, Worker,
};
use std::os::raw::c_void;
use std::sync::{Arc, Condvar, Mutex};

#[path = "../../../test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/worker.txt"));

/// The oracle's output for `script` on stdin.
fn run_oracle(script: &str) -> String {
    CPP.text(script)
}

/// The plugin the script drives: it prints every call, answers `respond_in_work` times, and the first
/// work waits for `release-work` when `block` is set.
struct Plugin {
    out: Arc<Mutex<String>>,
    respond_in_work: u32,
    fail: bool,
    block: bool,
    entered: Arc<(Mutex<u32>, Condvar)>,
    released: Arc<(Mutex<bool>, Condvar)>,
}

fn push_hex(out: &mut String, tag: &str, size: u32, data: *const c_void) {
    out.push_str(tag);
    if size != 0 {
        out.push(' ');
        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
        for byte in bytes {
            out.push_str(&format!("{byte:02x}"));
        }
    }
    out.push('\n');
}

unsafe extern "C" fn work(
    handle: *mut c_void,
    respond: LV2_Worker_Respond_Function,
    context: *mut c_void,
    size: u32,
    data: *const c_void,
) -> LV2_Worker_Status {
    let plugin = unsafe { &mut *(handle as *mut Plugin) };
    {
        let (lock, cond) = &*plugin.entered;
        *lock.lock().unwrap() += 1;
        cond.notify_all();
    }
    push_hex(&mut plugin.out.lock().unwrap(), "w", size, data);
    if plugin.block {
        plugin.block = false;
        let (lock, cond) = &*plugin.released;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = cond.wait(released).unwrap();
        }
    }
    // The answer carries its ordinal in the first byte, so the order the responses come back in is
    // visible (the work's own bytes are all the same in the scripts).
    for index in 1..=plugin.respond_in_work {
        let mut answer = if size == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) }.to_vec() };
        if !answer.is_empty() {
            answer[0] = index as u8;
        }
        let status = unsafe { respond(context, size, if answer.is_empty() { std::ptr::null() } else { answer.as_ptr().cast() }) };
        plugin.out.lock().unwrap().push_str(&format!("s respond {}\n", status as i32));
    }
    if plugin.fail { LV2_Worker_Status::ErrUnknown } else { LV2_Worker_Status::Success }
}

unsafe extern "C" fn response(handle: *mut c_void, size: u32, data: *const c_void) -> LV2_Worker_Status {
    let plugin = unsafe { &*(handle as *const Plugin) };
    push_hex(&mut plugin.out.lock().unwrap(), "r", size, data);
    LV2_Worker_Status::Success
}

unsafe extern "C" fn end(handle: *mut c_void) -> LV2_Worker_Status {
    let plugin = unsafe { &*(handle as *const Plugin) };
    plugin.out.lock().unwrap().push_str("e\n");
    LV2_Worker_Status::Success
}

fn parse_hex(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex")).collect()
}

/// What the Rust Worker prints for `script`, in the oracle's format.
fn run_rust(script: &str) -> String {
    static INTERFACE: LV2_Worker_Interface = LV2_Worker_Interface { work: Some(work), work_response: Some(response), end_run: Some(end) };
    let out = Arc::new(Mutex::new(String::new()));
    let entered = Arc::new((Mutex::new(0), Condvar::new()));
    let released = Arc::new((Mutex::new(false), Condvar::new()));
    let mut plugin = Plugin { out: out.clone(), respond_in_work: 1, fail: false, block: false, entered: entered.clone(), released: released.clone() };
    let mut worker = Worker::new(true);
    for line in script.lines() {
        if let Some(mode) = line.strip_prefix("attach ") {
            let offline = mode == "offline";
            worker = Worker::new(offline);
            plugin.block = false;
            worker.attach(&mut plugin as *mut Plugin as *mut c_void, &INTERFACE).expect("attach");
        } else if line == "schedule" || line.starts_with("schedule ") {
            let hex = if line.len() > 9 { &line[9..] } else { "" };
            let bytes = parse_hex(hex);
            let feature = worker.feature();
            let status = unsafe {
                let schedule = (*feature).schedule_work;
                schedule((*feature).handle, bytes.len() as u32, if bytes.is_empty() { std::ptr::null() } else { bytes.as_ptr().cast() })
            };
            out.lock().unwrap().push_str(&format!("s schedule {}\n", status as i32));
        } else if let Some(count) = line.strip_prefix("respond-in-work ") {
            plugin.respond_in_work = count.parse().expect("a count");
        } else if let Some(value) = line.strip_prefix("work-fails ") {
            plugin.fail = value != "0";
        } else if let Some(value) = line.strip_prefix("block-work ") {
            plugin.block = value != "0";
        } else if line == "wait-work" {
            let (lock, cond) = &*entered;
            let mut count = lock.lock().unwrap();
            while *count == 0 {
                count = cond.wait(count).unwrap();
            }
        } else if line == "release-work" {
            let (lock, cond) = &*released;
            *lock.lock().unwrap() = true;
            cond.notify_all();
        } else if line == "emit" {
            worker.emitResponses();
        } else if line == "endrun" {
            worker.endRun();
        } else if line == "quiesce" {
            worker.quiesce();
            out.lock().unwrap().push_str("q\n");
        } else if line == "resume" {
            worker.resume();
        } else if line == "finish" {
            worker.finish();
        } else if line.is_empty() {
        } else {
            out.lock().unwrap().push_str(&format!("? {line}\n"));
        }
        out.lock().unwrap().push_str(&format!("d {} {}\n", worker.drops(), worker.errors()));
    }
    drop(worker);
    let result = out.lock().unwrap().clone();
    result
}

/// The lines that start with any of `keep`.
fn filter(out: &str, keep: &[&str]) -> String {
    let mut result = String::new();
    for line in out.lines() {
        if keep.iter().any(|prefix| line.starts_with(prefix)) {
            result.push_str(line);
            result.push('\n');
        }
    }
    result
}

/// The lines that start with none of `drop`.
fn filter_out(out: &str, drop: &[&str]) -> String {
    let mut result = String::new();
    for line in out.lines() {
        if !drop.iter().any(|prefix| line.starts_with(prefix)) {
            result.push_str(line);
            result.push('\n');
        }
    }
    result
}

/// Online, the counts a command prints can race the worker thread: only those printed right after a
/// quiesce (it drained and joined) are kept, with every other line but the counts.
fn settled_counts(out: &str) -> String {
    let mut result = String::new();
    let mut after_quiesce = false;
    for line in out.lines() {
        if !line.starts_with("d ") || after_quiesce {
            result.push_str(line);
            result.push('\n');
        }
        after_quiesce = line == "q";
    }
    result
}

/// What `out` says that no thread's timing changes: all of it offline; online the work calls, the plugin's answers and the
/// responses delivered, each in order, then the rest.
fn settled(script: &str, out: &str) -> String {
    if !script.contains("attach online") {
        return out.into();
    }
    let parts = [filter(out, &["w"]), filter(out, &["s respond"]), filter(out, &["r"]), filter_out(&settled_counts(out), &["w", "r", "s respond"])];
    parts.join("--\n")
}

/// The same script through both, every result compared.
fn compare(script: &str) {
    let expected = run_oracle(script);
    let actual = settled(script, &run_rust(script));
    assert_eq!(expected, actual, "the worker:\n--- C++\n{expected}\n--- Rust\n{actual}");
}

#[test]
fn the_worker_matches_the_cpp_offline() {
    compare("attach offline\nrespond-in-work 1\nschedule 00\nschedule\nemit\nendrun\nfinish\n");
}

#[test]
fn the_worker_matches_the_cpp_offline_sizes() {
    let packet = "ab".repeat(4096);
    let oversized = "cd".repeat(4097);
    compare(&format!("attach offline\nschedule 00\nschedule {packet}\nschedule {oversized}\nfinish\n"));
}

#[test]
fn the_worker_matches_the_cpp_offline_before_attach_and_after_finish() {
    compare("schedule 00\nattach offline\nschedule 00\nfinish\nschedule 00\n");
}

#[test]
fn the_worker_matches_the_cpp_offline_responses_beyond_the_capacity() {
    compare("attach offline\nrespond-in-work 33\nschedule 00\nemit\nfinish\n");
    compare("attach offline\nrespond-in-work 32\nschedule 00\nemit\nfinish\n");
}

#[test]
fn the_worker_matches_the_cpp_offline_a_work_that_fails() {
    compare("attach offline\nwork-fails 1\nschedule 00\nendrun\nfinish\n");
    compare("attach offline\nwork-fails 0\nrespond-in-work 0\nschedule 00\nemit\nfinish\n");
}

#[test]
fn the_worker_matches_the_cpp_offline_state_cycles() {
    compare("attach offline\nschedule 00\nquiesce\nresume\nschedule 00\nquiesce\nfinish\n");
}

#[test]
fn the_worker_matches_the_cpp_online() {
    compare("attach online\nschedule 00\nquiesce\nresume\nschedule 01\nfinish\n");
}

#[test]
fn the_worker_matches_the_cpp_online_the_queue_is_bounded() {
    let mut script = String::from("attach online\nblock-work 1\nschedule 00\nwait-work\n");
    for _ in 0..32 {
        script.push_str("schedule 00\n");
    }
    script.push_str("schedule 00\nrelease-work\nquiesce\nfinish\n");
    compare(&script);
}
#[test]
fn the_worker_matches_the_cpp_online_sizes_failures_and_responses() {
    let packet = "ab".repeat(4096);
    let oversized = "cd".repeat(4097);
    compare(&format!("attach online\nschedule\nschedule {packet}\nschedule {oversized}\nquiesce\nresume\nwork-fails 1\nschedule 00\nquiesce\nresume\nwork-fails 0\nrespond-in-work 33\nschedule 00\nquiesce\nfinish\nschedule 00\n"));
}

#[test]
fn an_interface_without_work_or_work_response_is_refused() {
    let mut plugin = 0u8;
    let instance = &mut plugin as *mut u8 as *mut c_void;
    let worker = Worker::new(true);
    assert!(worker.attach(instance, &LV2_Worker_Interface { work: None, work_response: Some(response), end_run: None }).is_err());
    assert!(worker.attach(instance, &LV2_Worker_Interface { work: Some(work), work_response: None, end_run: None }).is_err());
    assert!(worker.attach(std::ptr::null_mut(), &LV2_Worker_Interface { work: Some(work), work_response: Some(response), end_run: None }).is_err());
}
