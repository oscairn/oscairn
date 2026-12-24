// SPDX-License-Identifier: AGPL-3.0-or-later
// #23 stage 9's differential for the hardware service: the C++ service (core/hardware/src/service.cpp)
// and capabilities reader, with the simulated accelerator, driven through one fixed script by
// tests/service_oracle.cpp; this test drives the same script through the Rust port and compares the
// transcript byte for byte. Every status, lease, info field, failure, JSON document and output byte
// (hex, floats exact) must match.

use oscairn_hardware_timeline::capabilities::{from_profile, Accelerator, Capabilities, ClockDomain};
use oscairn_hardware_timeline::service::*;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};

#[path = "../../../test-support/recorded.rs"]
mod recorded;
/// What the C++ answered; it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/service.txt"));

static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("tests/service_oracle.cpp");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("service-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let core = manifest.join("../..");
    let built = Command::new(cxx)
        .args(["-std=c++17", "-O0", "-pthread"])
        .arg("-I")
        .arg(core.join("hardware/include"))
        .arg("-I")
        .arg(core.join("hardware/tests"))
        .arg("-I")
        .arg(core.join("control/third_party"))
        .arg("-I")
        .arg(core.join("plugin-host/include"))
        .arg("-I")
        .arg(core.join("clap-host/third_party/clap/include"))
        .arg("-I")
        .arg(core.join("clap-ext/include"))
        .arg(&source)
        .arg(core.join("hardware/src/service.cpp"))
        .arg(core.join("hardware/src/capabilities.cpp"))
        .arg(core.join("hardware/tests/simulated.cpp"))
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

fn oracle() -> String {
    CPP.text(std::fs::read(profile_path()).expect("the simulated profile"), ask_cpp)
}

fn ask_cpp() -> String {
    let child = Command::new(&*ORACLE).arg(profile_path()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("runs the oracle");
    let out = child.wait_with_output().expect("waits for the oracle");
    assert!(out.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
}

fn profile_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/simulated-profile.json")
}

const SIM_ABI: &str = "oscairn.sim/1";
const SINE_OP: &str = "oscairn.sim.sine/1";

struct SimulatedDriver {
    fail_from: AtomicI64,
    late_from: AtomicI64,
    late_until: AtomicI64,
    jobs: AtomicU64,
}

impl SimulatedDriver {
    fn new() -> Arc<Self> {
        Arc::new(SimulatedDriver {
            fail_from: AtomicI64::new(i64::MAX),
            late_from: AtomicI64::new(i64::MAX),
            late_until: AtomicI64::new(i64::MAX),
            jobs: AtomicU64::new(0),
        })
    }
}

struct SimDriver(Arc<SimulatedDriver>);

impl Driver for SimDriver {
    fn abi(&self) -> String {
        SIM_ABI.into()
    }
    fn open(&mut self, a: &Accelerator) -> String {
        if a.firmware.id == "oscairn.sim" {
            String::new()
        } else {
            "firmware oscairn.sim is not installed".into()
        }
    }
    fn run(&self, operation: &str, time: i64, frames: u32, input: &[u8], output: &mut [u8], output_bytes: &mut u32) -> i32 {
        let d = &self.0;
        d.jobs.fetch_add(1, Ordering::SeqCst);
        if time >= d.fail_from.load(Ordering::SeqCst) {
            return OSCAIRN_HARDWARE_FAILED;
        }
        if time >= d.late_from.load(Ordering::SeqCst) && time < d.late_until.load(Ordering::SeqCst) {
            return OSCAIRN_HARDWARE_LATE;
        }
        if operation != SINE_OP || input.len() != 24 || *output_bytes < frames.wrapping_mul(4) {
            return OSCAIRN_HARDWARE_INVALID;
        }
        let phase = f64::from_ne_bytes(input[0..8].try_into().unwrap());
        let increment = f64::from_ne_bytes(input[8..16].try_into().unwrap());
        let gain = f32::from_ne_bytes(input[16..20].try_into().unwrap());
        for i in 0..frames as usize {
            let v = (f64::from(gain) * (phase + i as f64 * increment).sin()) as f32;
            output[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
        }
        *output_bytes = frames * 4;
        OSCAIRN_HARDWARE_OK
    }
}

fn sim() -> (Vec<Box<dyn Driver>>, Arc<SimulatedDriver>) {
    let d = SimulatedDriver::new();
    (vec![Box::new(SimDriver(Arc::clone(&d)))], d)
}

fn request(voices: u32, memory: u64, region: Option<&str>) -> Request<'_> {
    Request {
        operation: Some(SINE_OP),
        bank: None,
        region,
        voices,
        parts: 0,
        memory_bytes: memory,
        max_input_bytes: 24,
        max_output_bytes: 512 * 4,
        cpu_fallback_us: 0,
    }
}

fn field(tag: &str, s: &str) -> String {
    format!("{tag} {}:{}", s.len(), s)
}

fn status(tag: &str, s: i32, out: &mut String) {
    out.push_str(&format!("status {tag} {s}\n"));
}

fn lease(tag: &str, l: &Lease, out: &mut String) {
    out.push_str(&format!("lease {tag} id={} pipeline={} fallback={}\n", l.id, l.pipeline_frames, l.cpu_fallback as u8));
}

fn hex(tag: &str, bytes: &[u8], out: &mut String) {
    out.push_str("hex ");
    out.push_str(tag);
    out.push(' ');
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out.push('\n');
}

fn info(tag: &str, ok: bool, a: &AcceleratorInfo, out: &mut String) {
    out.push_str(&format!("info {tag} ok={}\n", ok as u8));
    if !ok {
        return;
    }
    hex("id", &a.id, out);
    hex("kind", &a.kind, out);
    hex("abi", &a.abi, out);
    hex("firmware", &a.firmware, out);
    hex("firmware_version", &a.firmware_version, out);
    out.push_str(&format!(
        "capacity voices={} parts={} memory={} pipeline={} offline={} available={}\n",
        a.voices, a.parts, a.memory_bytes, a.pipeline_frames, a.offline as u8, a.available as u8
    ));
}

fn failure(tag: &str, f: &Failure, out: &mut String) {
    out.push_str(&format!("failure {tag} accelerator="));
    out.push_str(&field("", &f.accelerator));
    out.push_str(&format!(" lease={} time={} fallback={}\n", f.lease, f.time, f.cpu_fallback as u8));
}

fn failures(tag: &str, v: &[Failure], out: &mut String) {
    out.push_str(&format!("failures {tag} count={}\n", v.len()));
    for (i, f) in v.iter().enumerate() {
        failure(&i.to_string(), f, out);
    }
}

fn json(tag: &str, s: &str, out: &mut String) {
    out.push_str(&format!("json {tag} "));
    out.push_str(&field("", s));
    out.push('\n');
}

fn text(tag: &str, s: &str, out: &mut String) {
    out.push_str(&format!("text {tag} "));
    out.push_str(&field("", s));
    out.push('\n');
}

fn out_line(tag: &str, st: i32, steady: i64, bytes: u32, data: &[u8], out: &mut String) {
    out.push_str(&format!("out {tag} status={st} steady={steady} bytes={bytes} data="));
    for b in &data[..bytes as usize] {
        out.push_str(&format!("{b:02x}"));
    }
    out.push('\n');
}

fn result_collect(tag: &str, s: &Service, owner: usize, epoch: u32, id: u32, out: &mut String) {
    let mut buffer = [0u8; 512 * 4];
    let (st, steady, bytes) = {
        let mut r = ResultBuffer { steady_time: 0, output: Some(&mut buffer), output_bytes: (512 * 4) as u32 };
        let st = s.collect(owner, epoch, id, &mut r);
        (st, r.steady_time, r.output_bytes)
    };
    out_line(tag, st, steady, bytes, &buffer, out);
}

fn sine_job(phase: f64, increment: f64, gain: f32) -> [u8; 24] {
    let mut b = [0u8; 24];
    b[0..8].copy_from_slice(&phase.to_ne_bytes());
    b[8..16].copy_from_slice(&increment.to_ne_bytes());
    b[16..20].copy_from_slice(&gain.to_ne_bytes());
    b
}

fn script(caps: &Capabilities, out: &mut String) {
    // CPU-only.
    {
        let cpu = Service::new(Capabilities::default(), Vec::new(), 0);
        status("cpu.count", cpu.count() as i32, out);
        let mut a = AcceleratorInfo::default();
        let ok = cpu.get(0, &mut a);
        info("cpu.get0", ok, &a, out);
        status("cpu.supports0", cpu.supports(0, Some(SINE_OP)) as i32, out);
        let mut l = Lease::default();
        status("cpu.reserve", cpu.reserve(0x1000, 0, &request(1, 0, None), &mut l), out);
        text("cpu.unavailable", &cpu.unavailable(0), out);
        failures("cpu.failures", &cpu.failures(), out);
        json("cpu.json", &cpu.json(), out);
        status("cpu.current.count", current().count() as i32, out);
        json("cpu.current.json", &current().json(), out);
    }
    // Declared, no service in the build.
    {
        let none = Service::new(caps.clone(), Vec::new(), 0);
        let mut a = AcceleratorInfo::default();
        let ok = none.get(0, &mut a);
        info("none.get0", ok, &a, out);
        text("none.unavailable", &none.unavailable(0), out);
        text("none.unavailable1", &none.unavailable(1), out);
        let mut l = Lease::default();
        status("none.reserve", none.reserve(0x1000, 0, &request(1, 0, None), &mut l), out);
        json("none.json", &none.json(), out);
    }
    // Wrong firmware.
    {
        let mut other = caps.clone();
        other.accelerators[0].firmware.id = "oscairn.sim.beta".into();
        let (drivers, _drv) = sim();
        let wrong = Service::new(other, drivers, 0);
        let mut a = AcceleratorInfo::default();
        let ok = wrong.get(0, &mut a);
        info("wrong.get0", ok, &a, out);
        text("wrong.unavailable", &wrong.unavailable(0), out);
        json("wrong.json", &wrong.json(), out);
    }
    // Discovery and reservations: 8 voices, 2 parts, 64 KiB, exclusive region osc.
    {
        let (drivers, _drv) = sim();
        let s = Service::new(caps.clone(), drivers, 30);
        let mut a = AcceleratorInfo::default();
        let ok = s.get(0, &mut a);
        info("s.get0", ok, &a, out);
        status("s.get1", s.get(1, &mut a) as i32, out);
        status("s.supports.sine", s.supports(0, Some(SINE_OP)) as i32, out);
        status("s.supports.saw", s.supports(0, Some("oscairn.sim.saw/1")) as i32, out);
        status("s.supports.null", s.supports(0, None) as i32, out);
        status("s.supports.index1", s.supports(1, Some(SINE_OP)) as i32, out);
        let o1 = 0x1000usize;
        let o2 = 0x2000usize;
        let mut l1 = Lease::default();
        let mut l2 = Lease::default();
        let mut l3 = Lease::default();
        let mut l4 = Lease::default();
        let mut bad = request(1, 0, None);
        bad.operation = None;
        status("s.reserve.nullop", s.reserve(o1, 0, &bad, &mut l1), out);
        bad = request(1, 0, None);
        bad.max_input_bytes = (16u32 << 20) + 1;
        status("s.reserve.biginput", s.reserve(o1, 0, &bad, &mut l1), out);
        bad = request(1, 0, None);
        bad.max_output_bytes = (16u32 << 20) + 1;
        status("s.reserve.bigoutput", s.reserve(o1, 0, &bad, &mut l1), out);
        status("s.reserve.index1", s.reserve(o1, 1, &request(1, 0, None), &mut l1), out);
        status("s.reserve.5", s.reserve(o1, 0, &request(5, 0, None), &mut l1), out);
        lease("l1", &l1, out);
        status("s.reserve.4", s.reserve(o2, 0, &request(4, 0, None), &mut l2), out);
        status("s.reserve.3", s.reserve(o2, 0, &request(3, 0, None), &mut l2), out);
        lease("l2", &l2, out);
        s.release(o2, l1.id);
        status("s.reserve.region_after_ignored_release", s.reserve(o2, 0, &request(0, 0, Some("osc")), &mut l3), out);
        lease("l3", &l3, out);
        s.release(o1, l1.id);
        status("s.reserve.4_after_release", s.reserve(o2, 0, &request(4, 0, None), &mut l1), out);
        lease("l1b", &l1, out);
        s.release(o2, l1.id);
        s.release(o2, l3.id);
        s.release(o2, l2.id);
        status("s.reserve.mem40000", s.reserve(o1, 0, &request(0, 40000, None), &mut l1), out);
        status("s.reserve.mem30000", s.reserve(o2, 0, &request(0, 30000, None), &mut l3), out);
        s.release(o1, l1.id);
        status("s.reserve.region1", s.reserve(o1, 0, &request(0, 0, Some("osc")), &mut l1), out);
        status("s.reserve.region_busy", s.reserve(o2, 0, &request(0, 0, Some("osc")), &mut l3), out);
        let mut bank = request(0, 0, None);
        bank.bank = Some("saw");
        let mut region = request(0, 0, Some("fx"));
        region.region = Some("fx");
        let mut op = request(0, 0, None);
        op.operation = Some("oscairn.sim.saw/1");
        let mut emptybank = request(0, 0, None);
        emptybank.bank = Some("");
        let mut emptyregion = request(0, 0, None);
        emptyregion.region = Some("");
        status("s.reserve.badbank", s.reserve(o2, 0, &bank, &mut l3), out);
        status("s.reserve.badregion", s.reserve(o2, 0, &region, &mut l3), out);
        status("s.reserve.badop", s.reserve(o2, 0, &op, &mut l3), out);
        status("s.reserve.emptybank", s.reserve(o2, 0, &emptybank, &mut l3), out);
        status("s.reserve.emptyregion", s.reserve(o2, 0, &emptyregion, &mut l3), out);
        let mut parts = request(0, 0, None);
        parts.parts = 3;
        status("s.reserve.parts3", s.reserve(o2, 0, &parts, &mut l3), out);
        let mut parts2 = request(0, 0, None);
        parts2.parts = 2;
        status("s.reserve.parts2", s.reserve(o2, 0, &parts2, &mut l3), out);
        lease("l3parts", &l3, out);
        s.release(o2, l3.id);
        // Owners, jobs, epochs.
        let job = sine_job(0.0, 0.1, 0.5);
        let j = Job { steady_time: 0, frames: 64, input: Some(&job), input_bytes: 24 };
        status("s.submit.other_owner", s.submit(o2, 1, l1.id, &j), out);
        let mut buffer = [0u8; 512 * 4];
        let mut r = ResultBuffer { steady_time: 0, output: Some(&mut buffer), output_bytes: (512 * 4) as u32 };
        status("s.collect.nothing", s.collect(o1, 1, l1.id, &mut r), out);
        status("s.submit.1", s.submit(o1, 1, l1.id, &j), out);
        status("s.submit.busy", s.submit(o1, 1, l1.id, &j), out);
        result_collect("collect.1", &s, o1, 1, l1.id, out);
        status("s.submit.2", s.submit(o1, 1, l1.id, &j), out);
        result_collect("collect.stale", &s, o1, 2, l1.id, out);
        status("s.submit.3", s.submit(o1, 1, l1.id, &j), out);
        {
            let mut small = [0u8; 16];
            let mut rs = ResultBuffer { steady_time: 0, output: Some(&mut small), output_bytes: 16 };
            status("s.collect.small", s.collect(o1, 1, l1.id, &mut rs), out);
            out.push_str(&format!("small bytes={}\n", rs.output_bytes));
        }
        status("s.submit.4", s.submit(o1, 1, l1.id, &j), out);
        {
            let mut rn = ResultBuffer { steady_time: 0, output: None, output_bytes: (512 * 4) as u32 };
            status("s.collect.null", s.collect(o1, 1, l1.id, &mut rn), out);
            out.push_str(&format!("null bytes={}\n", rn.output_bytes));
        }
        let big = Job { steady_time: 0, frames: 64, input: Some(&job), input_bytes: 4096 };
        status("s.submit.biginput", s.submit(o1, 1, l1.id, &big), out);
        let nullbytes = Job { steady_time: 0, frames: 64, input: None, input_bytes: 24 };
        status("s.submit.nullinput", s.submit(o1, 1, l1.id, &nullbytes), out);
        let zeroinput = Job { steady_time: 0, frames: 64, input: None, input_bytes: 0 };
        status("s.submit.zeroinput", s.submit(o1, 1, l1.id, &zeroinput), out);
        result_collect("collect.zeroinput", &s, o1, 1, l1.id, out);
        let late_time = Job { steady_time: 123, frames: 64, input: Some(&job), input_bytes: 24 };
        status("s.submit.time123", s.submit(o1, 7, l1.id, &late_time), out);
        result_collect("collect.time123", &s, o1, 7, l1.id, out);
        // Bad lease ids.
        status("s.submit.id0", s.submit(o1, 1, 0, &j), out);
        status("s.submit.id65", s.submit(o1, 1, 65, &j), out);
        status("s.collect.id0", s.collect(o1, 1, 0, &mut r), out);
        s.release(o1, 0);
        status("s.release.id0", 0, out);
        // CPU fallback accounting: 30 us.
        let mut fallback = request(1, 0, None);
        fallback.cpu_fallback_us = 20;
        status("s.reserve.fb20", s.reserve(o1, 0, &fallback, &mut l2), out);
        lease("l2fb", &l2, out);
        status("s.reserve.fb20_again", s.reserve(o2, 0, &fallback, &mut l4), out);
        lease("l4fb", &l4, out);
        s.release_all(o1);
        s.release_all(o2);
        json("s.json.empty", &s.json(), out);
        let mut fb30 = request(1, 0, None);
        fb30.cpu_fallback_us = 30;
        status("s.reserve.fb30", s.reserve(o1, 0, &fb30, &mut l2), out);
        lease("l2fb30", &l2, out);
        s.release(o1, l2.id);
        let mut fb31 = request(1, 0, None);
        fb31.cpu_fallback_us = 31;
        status("s.reserve.fb31", s.reserve(o1, 0, &fb31, &mut l2), out);
        lease("l2fb31", &l2, out);
        let mut fb0 = request(1, 0, None);
        fb0.cpu_fallback_us = 0;
        status("s.reserve.fb0", s.reserve(o1, 0, &fb0, &mut l2), out);
        lease("l2fb0", &l2, out);
        s.release_all(o1);
        json("s.json.freed", &s.json(), out);
        {
            let mut maxin = request(0, 0, None);
            maxin.max_input_bytes = 16 << 20;
            maxin.max_output_bytes = 0;
            status("s.reserve.max_transfer", s.reserve(o1, 0, &maxin, &mut l2), out);
            lease("max_transfer", &l2, out);
            s.release(o1, l2.id);
        }
        {
            let (drivers, _drv) = sim();
            let many = Service::new(caps.clone(), drivers, 0);
            let mut leases = vec![Lease::default(); 65];
            for lease in leases.iter_mut().take(64) {
                status("many.reserve", many.reserve(o1, 0, &request(0, 0, None), lease), out);
                out.push_str(&format!("many.id {}\n", lease.id));
            }
            status("many.65", many.reserve(o1, 0, &request(0, 0, None), &mut leases[64]), out);
            many.release(o1, leases[0].id);
            status("many.reuse", many.reserve(o1, 0, &request(0, 0, None), &mut leases[0]), out);
            out.push_str(&format!("many.reuse.id {}\n", leases[0].id));
            many.release_all(o1);
            json("many.json", &many.json(), out);
        }
    }
    // A failure: one failure fails every lease on it, and is reported.
    {
        let (drivers, drv) = sim();
        let s = Service::new(caps.clone(), drivers, 100);
        let owner = 0x3000usize;
        let mut l = Lease::default();
        status("f.reserve", s.reserve(owner, 0, &request(1, 0, Some("osc")), &mut l), out);
        lease("f.l", &l, out);
        let job = sine_job(0.0, 0.1, 0.5);
        drv.fail_from.store(100, Ordering::SeqCst);
        let j0 = Job { steady_time: 0, frames: 64, input: Some(&job), input_bytes: 24 };
        status("f.submit0", s.submit(owner, 1, l.id, &j0), out);
        result_collect("f.collect0", &s, owner, 1, l.id, out);
        let j100 = Job { steady_time: 100, frames: 64, input: Some(&job), input_bytes: 24 };
        status("f.submit100", s.submit(owner, 1, l.id, &j100), out);
        result_collect("f.collect100", &s, owner, 1, l.id, out);
        status("f.submit_again", s.submit(owner, 1, l.id, &j100), out);
        text("f.unavailable", &s.unavailable(0), out);
        let mut a = AcceleratorInfo::default();
        let ok = s.get(0, &mut a);
        info("f.get0", ok, &a, out);
        let mut l2 = Lease::default();
        status("f.reserve_after_fail", s.reserve(owner, 0, &request(0, 0, None), &mut l2), out);
        failures("f.failures", &s.failures(), out);
        json("f.json", &s.json(), out);
        s.release(owner, l.id);
        failures("f.failures_released", &s.failures(), out);
        json("f.json_released", &s.json(), out);
    }
    // A late job is not a failure.
    {
        let (drivers, drv) = sim();
        let s = Service::new(caps.clone(), drivers, 0);
        let owner = 0x4000usize;
        let mut l = Lease::default();
        status("late.reserve", s.reserve(owner, 0, &request(0, 0, None), &mut l), out);
        drv.late_from.store(50, Ordering::SeqCst);
        drv.late_until.store(52, Ordering::SeqCst);
        let job = sine_job(0.0, 0.1, 0.5);
        let j50 = Job { steady_time: 50, frames: 64, input: Some(&job), input_bytes: 24 };
        status("late.submit50", s.submit(owner, 1, l.id, &j50), out);
        result_collect("late.collect50", &s, owner, 1, l.id, out);
        let j52 = Job { steady_time: 52, frames: 64, input: Some(&job), input_bytes: 24 };
        status("late.submit52", s.submit(owner, 1, l.id, &j52), out);
        result_collect("late.collect52", &s, owner, 1, l.id, out);
        failures("late.failures", &s.failures(), out);
        text("late.unavailable", &s.unavailable(0), out);
        json("late.json", &s.json(), out);
    }
    // Unknown capacity is not promised.
    {
        let mut unknown = caps.clone();
        unknown.accelerators[0].voices = None;
        unknown.accelerators[0].parts = None;
        unknown.accelerators[0].memory = None;
        let (drivers, _drv) = sim();
        let s = Service::new(unknown, drivers, 0);
        let mut a = AcceleratorInfo::default();
        let ok = s.get(0, &mut a);
        info("unknown.get0", ok, &a, out);
        let mut l = Lease::default();
        status("unknown.voices1", s.reserve(0, 0, &request(1, 0, None), &mut l), out);
        status("unknown.memory1", s.reserve(0, 0, &request(0, 1, None), &mut l), out);
        let mut parts = request(0, 0, None);
        parts.parts = 1;
        status("unknown.parts1", s.reserve(0, 0, &parts, &mut l), out);
        status("unknown.zero", s.reserve(0, 0, &request(0, 0, None), &mut l), out);
        lease("unknown.l", &l, out);
        json("unknown.json", &s.json(), out);
    }
    // JSON escaping and %.17g formatting across exponent boundaries.
    {
        let mut styled = caps.clone();
        styled.accelerators[0].device = "a\"b\\c\nd\x01e\x7f".into();
        styled.clocks[0].rate = 0.1;
        styled.clocks[0].drift_ppm = Some(-0.0);
        let c2 = ClockDomain { id: "c2".into(), rate: 1e-4, drift_ppm: Some(1e-5), ..Default::default() };
        let c3 = ClockDomain { id: "c3".into(), rate: 1e16, drift_ppm: Some(1e17), ..Default::default() };
        let c4 = ClockDomain { id: "c4".into(), rate: 1e-323, drift_ppm: Some(1234567890123456.0), ..Default::default() };
        styled.clocks.push(c2);
        styled.clocks.push(c3);
        styled.clocks.push(c4);
        let s = Service::new(styled, Vec::new(), 0);
        json("styled.json", &s.json(), out);
    }
    // Process-wide current. Runtime input keeps this in a OnceLock; no allocation is leaked.
    {
        static SERVICE: OnceLock<Service> = OnceLock::new();
        let (drivers, _drv) = sim();
        let s = SERVICE.get_or_init(|| Service::new(caps.clone(), drivers, 0));
        set_current(s);
        out.push_str(&format!("current.count {}\n", current().count()));
        json("current.json", &current().json(), out);
        clear_current();
        out.push_str(&format!("current.restored {}\n", current().count()));
    }
}

#[test]
fn the_service_matches_the_cpp_reference() {
    let bytes = std::fs::read(profile_path()).expect("reads the shipped simulated profile");
    let profile = String::from_utf8(bytes).expect("the profile is UTF-8");
    let caps = from_profile(&profile).expect("the simulated profile parses");
    let mut actual = String::new();
    script(&caps, &mut actual);
    let expected = oracle();
    if actual != expected {
        for (i, (a, e)) in actual.lines().zip(expected.lines()).enumerate() {
            if a != e {
                panic!("line {} differs:\n rust: {a}\n  c++: {e}", i + 1);
            }
        }
        panic!("transcript lengths differ: rust {} lines, c++ {} lines", actual.lines().count(), expected.lines().count());
    }
}

#[test]
fn g17_handles_non_finite() {
    assert_eq!(g17(f64::NAN), "nan");
    assert_eq!(g17(f64::INFINITY), "inf");
    assert_eq!(g17(f64::NEG_INFINITY), "-inf");
}
