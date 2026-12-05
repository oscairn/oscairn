// SPDX-License-Identifier: AGPL-3.0-or-later
// #23 stage 9's vectors: core/hardware/tests/timeline_record.cpp drove the C++ timeline
// (core/hardware/include/oscairn/timeline.h) through one fixed deterministic script and printed one line per call
// with every output, doubles as their exact bits; its output is recorded in timeline_vectors.txt (first line: the
// commit it was recorded at). This test drives the same script through the Rust port and compares line by line, so a
// difference in the port's arithmetic or behavior fails here, not only a difference in a pass/fail threshold.

use oscairn_hardware_timeline::*;

// The recorder's seeded integer generator, written here so the same script gives the same numbers in C++ and Rust.
struct Rng {
    state: u64,
}

impl Rng {
    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % n as u64) as u32
    }
}

fn bits(out: &mut String, d: f64) {
    out.push_str(&format!(" {:016x}", d.to_bits()));
}

fn u32(out: &mut String, v: u32) {
    out.push_str(&format!(" {}", v));
}

fn u64(out: &mut String, v: u64) {
    out.push_str(&format!(" {}", v));
}

fn i64(out: &mut String, v: i64) {
    out.push_str(&format!(" {}", v));
}

fn b(out: &mut String, v: bool) {
    out.push_str(if v { " 1" } else { " 0" });
}

fn text(out: &mut String, s: &str) {
    out.push(' ');
    out.push_str(s);
}

fn kind_name(k: PlacementKind) -> &'static str {
    match k {
        PlacementKind::InBlock => "inBlock",
        PlacementKind::Late => "late",
        PlacementKind::Future => "future",
    }
}

fn print_placement(out: &mut String, p: &Placement) {
    text(out, kind_name(p.kind));
    u32(out, p.offset);
    u64(out, p.late_by);
    bits(out, p.uncertainty);
    text(out, if p.origin == Origin::Capture { "capture" } else { "receive" });
}

fn queued_name(q: Queued) -> &'static str {
    match q {
        Queued::Ok => "ok",
        Queued::Full => "full",
        Queued::Late => "late",
        Queued::StaleEpoch => "staleEpoch",
        Queued::Canceled => "canceled",
        Queued::Invalid => "invalid",
    }
}

fn output_kind_name(k: OutputKind) -> &'static str {
    match k {
        OutputKind::NoteOn => "noteOn",
        OutputKind::NoteOff => "noteOff",
        OutputKind::GateOn => "gateOn",
        OutputKind::GateOff => "gateOff",
        OutputKind::Data => "data",
    }
}

fn print_output(out: &mut String, e: &Output) {
    u32(out, e.endpoint);
    u64(out, e.deadline);
    u32(out, e.epoch);
    u32(out, e.generation);
    text(out, output_kind_name(e.kind));
    u32(out, e.channel as u32);
    u32(out, e.key as u32);
    u32(out, e.value as u32);
    u64(out, e.order);
}

fn print_stats(out: &mut String, s: &Stats) {
    u64(out, s.queued);
    u64(out, s.sent);
    u64(out, s.full);
    u64(out, s.late);
    u64(out, s.stale);
    u64(out, s.canceled);
    u32(out, s.occupancy);
    u32(out, s.peak);
}

fn script() -> String {
    let mut out = String::new();
    let mut rng = Rng { state: 0x4C494E4B00000001 }; // "LINK"

    // Several clocks: drift 0, +50, -120 and 200 ppm, offsets of both signs, a jump, a reset.
    let drifts = [0.0, 50.0, -120.0, 200.0];
    let offsets = [0i64, 123456789, -987654321, 42, -1];
    for (c, &drift) in drifts.iter().enumerate() {
        let offset = offsets[rng.below(5) as usize];
        let jump_at = if c == 2 { 240000 } else { u64::MAX };
        let jump = if c == 2 { 240 * 1000 } else { 0 };
        let clock = FakeClock { ticks_per_sample: 1000.0, drift_ppm: drift, offset, jump_at, jump };
        let mut map = ClockMap::new(1000.0, if c == 3 { 32.0 } else { 64.0 }); // a different jump threshold
        out.push_str(&format!("clock {} drift", c));
        bits(&mut out, drift);
        i64(&mut out, offset);
        u64(&mut out, jump_at);
        i64(&mut out, jump);
        out.push('\n');

        // Readings at block boundaries, with observe(), sample(), ticks(), driftPpm(), uncertainty() and
        // generation() at many points before, inside and after the readings.
        let mut s = 0u64;
        while s <= 480000 {
            let ticks = clock.ticks(s);
            let continuous = map.observe(s, ticks);
            out.push_str(&format!("observe {}", c));
            u64(&mut out, s);
            i64(&mut out, ticks);
            b(&mut out, continuous);
            b(&mut out, map.valid());
            u32(&mut out, map.generation());
            bits(&mut out, map.drift_ppm());
            bits(&mut out, map.uncertainty());
            out.push('\n');
            if (s / 128).is_multiple_of(37) { // sample() and ticks() at many points
                let probe = ticks + rng.below(2001) as i64 - 1000;
                out.push_str(&format!("probe {}", c));
                u64(&mut out, s);
                i64(&mut out, probe);
                bits(&mut out, map.sample(probe));
                i64(&mut out, map.ticks(s as f64 + rng.below(2001) as f64 - 1000.0));
                out.push('\n');
            }
            s += 128;
        }

        // place() for both origins with in-block, late and future inputs.
        for o in 0..2 {
            let origin = if o == 0 { Origin::Capture } else { Origin::Receive };
            let mut start = 896u64;
            while start <= 1408 {
                let inp = Input {
                    source: rng.below(4),
                    sequence: rng.below(1024),
                    ticks: clock.ticks(1000) + rng.below(257) as i64 - 128,
                    origin,
                };
                let p = place(&inp, &map, start, 128, 64);
                out.push_str(&format!("place {}", c));
                u32(&mut out, inp.source);
                u32(&mut out, inp.sequence);
                i64(&mut out, inp.ticks);
                u64(&mut out, start);
                print_placement(&mut out, &p);
                out.push('\n');
                start += 128;
            }
        }

        if c == 1 || c == 3 { // a reset, then readings again in a new generation
            let before = map.generation();
            map.reset();
            out.push_str(&format!("reset {}", c));
            u32(&mut out, before);
            u32(&mut out, map.generation());
            bits(&mut out, map.drift_ppm());
            bits(&mut out, map.uncertainty());
            out.push('\n');
            let mut s = 480128u64;
            while s <= 480128 + 128 * 8 {
                map.observe(s, clock.ticks(s));
                s += 128;
            }
            out.push_str(&format!("afterreset {}", c));
            u32(&mut out, map.generation());
            bits(&mut out, map.drift_ppm());
            bits(&mut out, map.uncertainty());
            out.push('\n');
        }
    }

    // OutputQueue: push results reaching every Queued value (ok, full, late, staleEpoch, canceled, invalid),
    // cancel, send with equal deadlines (the order), disconnect's releases and every stats field.
    for q in 0..4 {
        let mut queue = OutputQueue::with_reserve(if q == 3 { 8 } else { 32 }, if q == 2 { 0 } else { 16 });
        out.push_str(&format!("queue {}\n", q));
        let mut now = 0u64;
        let make = |kind: OutputKind, at: u64, key: u8, endpoint: u32, epoch: u32, gen: u32| Output {
            kind,
            deadline: at,
            key,
            endpoint,
            epoch,
            generation: gen,
            ..Output::default()
        };
        fn push(out: &mut String, queue: &mut OutputQueue, q: u32, e: Output, at: u64) {
            out.push_str(&format!("push {}", q));
            print_output(out, &e);
            u64(out, at);
            let r = queue.push(e, at);
            text(out, queued_name(r));
            u32(out, queue.size());
            out.push('\n');
        }

        // Every Queued value. invalid: endpoint past maxEndpoints. staleEpoch: a wrong epoch. canceled: an old
        // generation after a cancel. late: an ordinary event inside the lead time. full: the queue is full.
        push(&mut out, &mut queue, q, make(OutputKind::NoteOn, 100, 60, 0, 0, 0), now); // ok
        push(&mut out, &mut queue, q, make(OutputKind::NoteOn, 100, 61, 9, 0, 0), now); // invalid
        push(&mut out, &mut queue, q, make(OutputKind::NoteOn, 100, 62, 0, 1, 0), now); // staleEpoch
        push(&mut out, &mut queue, q, make(OutputKind::NoteOn, 4, 63, 0, 0, 0), now); // late: inside the lead time
        push(&mut out, &mut queue, q, make(OutputKind::NoteOff, 10, 60, 0, 0, 0), now); // a late release, still ok
        now = 200;
        for i in 0..OutputQueue::CAPACITY + 8 {
            // fill past capacity: ok then full
            push(&mut out, &mut queue, q, make(OutputKind::Data, 1000 + i as u64, 0, 0, 0, 0), now);
        }

        // send with equal deadlines (the order), then every stats field.
        now = 400;
        for i in 0..6 {
            push(&mut out, &mut queue, q, make(OutputKind::NoteOn, 500, 70 + i as u8, 0, 0, 0), now);
        }
        let mut handed: Vec<Output> = Vec::new();
        let sent = queue.send(500, |e| handed.push(*e));
        out.push_str(&format!("send {}", q));
        u64(&mut out, 500);
        u32(&mut out, sent);
        u32(&mut out, queue.size());
        for e in &handed {
            print_output(&mut out, e);
        }
        print_stats(&mut out, queue.stats());
        out.push('\n');

        // cancel: an old generation at or after the boundary goes; a note already on keeps its release at it.
        let boundary = queue.cancel(1, 600, now);
        out.push_str(&format!("cancel {}", q));
        u64(&mut out, boundary);
        u32(&mut out, queue.generation());
        print_stats(&mut out, queue.stats());
        out.push('\n');
        push(&mut out, &mut queue, q, make(OutputKind::NoteOn, 3000, 80, 0, 0, 0), now); // canceled: the old generation
        push(&mut out, &mut queue, q, make(OutputKind::NoteOn, 3000, 81, 0, 0, 1), now); // ok: the new generation

        // disconnect's releases and every stats field.
        let mut released: Vec<Output> = Vec::new();
        let n = queue.disconnect(7, |e| released.push(*e));
        out.push_str(&format!("disconnect {}", q));
        u32(&mut out, n);
        u32(&mut out, queue.size());
        u32(&mut out, queue.epoch());
        for e in &released {
            print_output(&mut out, e);
        }
        print_stats(&mut out, queue.stats());
        out.push('\n');
    }

    out
}

#[test]
fn timeline_vectors() {
    let recorded = include_str!("timeline_vectors.txt");
    let mut lines = recorded.split('\n');
    let commit = lines.next().expect("the vectors' first line is the commit they were recorded at");
    assert!(
        commit.len() == 40 && commit.bytes().all(|c| c.is_ascii_hexdigit()),
        "the vectors' first line is not a commit: {:?}",
        commit
    );
    let mut expected: Vec<&str> = lines.collect();
    if expected.last() == Some(&"") {
        expected.pop();
    }
    let actual = script();
    let mut actual_lines: Vec<&str> = actual.split('\n').collect();
    // The script ends with a newline, so the split holds a trailing empty line the recording does not.
    if actual_lines.last() == Some(&"") {
        actual_lines.pop();
    }
    assert_eq!(
        actual_lines.len(),
        expected.len(),
        "the script gave {} lines, the recording holds {}",
        actual_lines.len(),
        expected.len()
    );
    for (i, (a, e)) in actual_lines.iter().zip(expected.iter()).enumerate() {
        assert_eq!(a, e, "line {} differs from the recorded C++ output", i + 1);
    }
}