// SPDX-License-Identifier: AGPL-3.0-or-later
// #23 stage 9's differential: the C++ timeline test (core/hardware/tests/timeline.cpp before it was deleted) drove
// the same inputs through the C++ timeline; its output is recorded in timeline_cpp.txt. This test drives the same
// inputs through the Rust port and compares the transcript byte for byte. Every check and every printed number must
// match, so a difference in the port's arithmetic or behavior fails here.

use oscairn_hardware_timeline::*;

fn track(map: &mut ClockMap, clock: &FakeClock, from: u64, to: u64, mut jumps: Option<&mut u32>) -> f64 {
    let mut s = from;
    while s < to {
        if !map.observe(s, clock.ticks(s)) {
            if let Some(j) = jumps.as_deref_mut() {
                *j += 1;
            }
        }
        s += 128;
    }
    let mut worst: f64 = 0.0;
    let mut s = from;
    while s < to {
        worst = worst.max((map.sample(clock.ticks(s)) - s as f64).abs());
        s += 97;
    }
    worst
}

fn note(kind: OutputKind, at: u64, key: u8, generation: u32) -> Output {
    Output {
        kind,
        deadline: at,
        key,
        generation,
        ..Output::default()
    }
}

#[test]
fn differential() {
    let mut out = String::new();

    // A 48 MHz device timer against 48 kHz audio: 1000 ticks a sample.
    {
        let clock = FakeClock {
            ticks_per_sample: 1000.0,
            drift_ppm: 50.0,
            offset: 123456789,
            jump_at: u64::MAX,
            jump: 0,
        };
        let mut map = ClockMap::new(1000.0, 64.0);
        let error = track(&mut map, &clock, 0, 48000 * 10, None);
        out.push_str(&format!(
            "offset 123456789 ticks, +50 ppm: drift {:.4} ppm, uncertainty {:.5} samples, error {:.5} samples\n",
            map.drift_ppm(),
            map.uncertainty(),
            error
        ));
        out.push_str(&format!(
            "{}: a +50 ppm drift is estimated within 0.1 ppm (32 readings, 85 ms apart at the ends)\n",
            if (map.drift_ppm() - 50.0).abs() < 0.1 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: an offset device clock maps onto the timeline within 0.01 samples\n",
            if error < 0.01 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: the reported uncertainty is the residual: under 0.01 samples\n",
            if map.uncertainty() < 0.01 { "ok" } else { "FAIL" }
        ));
        let ahead = 48000 * 11;
        out.push_str(&format!(
            "{}: a second past the readings maps within 0.05 samples\n",
            if (map.sample(clock.ticks(ahead)) - ahead as f64).abs() < 0.05 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: and back to device ticks within 50 ticks (0.05 samples)\n",
            if (map.ticks(ahead as f64) - clock.ticks(ahead)).abs() <= 50 { "ok" } else { "FAIL" }
        ));
    }
    {
        let clock = FakeClock {
            ticks_per_sample: 1000.0,
            drift_ppm: -120.0,
            offset: -987654321,
            jump_at: u64::MAX,
            jump: 0,
        };
        let mut map = ClockMap::new(1000.0, 64.0);
        let error = track(&mut map, &clock, 0, 48000 * 10, None);
        out.push_str(&format!(
            "offset -987654321 ticks, -120 ppm: drift {:.4} ppm, error {:.5} samples\n",
            map.drift_ppm(),
            error
        ));
        out.push_str(&format!(
            "{}: a negative offset and -120 ppm map as well\n",
            if (map.drift_ppm() + 120.0).abs() < 0.1 && error < 0.01 { "ok" } else { "FAIL" }
        ));
    }
    // A clock that jumps 5 ms (240 samples) at sample 240000: the map restarts there.
    {
        let clock = FakeClock {
            ticks_per_sample: 1000.0,
            drift_ppm: 30.0,
            offset: 1000,
            jump_at: 240000,
            jump: 240 * 1000,
        };
        let mut map = ClockMap::new(1000.0, 64.0);
        let mut jumps = 0;
        track(&mut map, &clock, 0, 240000, Some(&mut jumps));
        let before = map.generation();
        let error = track(&mut map, &clock, 240000, 480000, Some(&mut jumps));
        out.push_str(&format!(
            "a 240-sample jump: {} jump(s) found, generation {} -> {}, error after {:.5} samples, drift {:.4} ppm\n",
            jumps,
            before,
            map.generation(),
            error,
            map.drift_ppm()
        ));
        out.push_str(&format!(
            "{}: the jump is found once and starts a new generation\n",
            if jumps == 1 && map.generation() == before + 1 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: after it the clock maps again within 0.01 samples\n",
            if error < 0.01 && (map.drift_ppm() - 30.0).abs() < 0.1 { "ok" } else { "FAIL" }
        ));
    }

    // Input timestamps, 64 samples of latency policy, blocks of 128.
    {
        let clock = FakeClock {
            ticks_per_sample: 1000.0,
            drift_ppm: 0.0,
            offset: 5000000,
            jump_at: u64::MAX,
            jump: 0,
        };
        let mut map = ClockMap::new(1000.0, 64.0);
        track(&mut map, &clock, 0, 4800, None);
        let inp = Input {
            source: 1,
            sequence: 7,
            ticks: clock.ticks(1000),
            origin: Origin::Capture,
        };
        let p = place(&inp, &map, 1024, 128, 64); // at 1064
        out.push_str(&format!(
            "{}: a capture at sample 1000 lands at offset 40 of the block at 1024, 64 later\n",
            if p.kind == PlacementKind::InBlock && p.offset == 40 { "ok" } else { "FAIL" }
        ));
        let p = place(&inp, &map, 1152, 128, 64);
        out.push_str(&format!(
            "{}: the same input for the block at 1152 is late by 88 samples\n",
            if p.kind == PlacementKind::Late && p.late_by == 88 { "ok" } else { "FAIL" }
        ));
        let p = place(&inp, &map, 896, 128, 64);
        out.push_str(&format!(
            "{}: and for the block at 896 it is not due yet\n",
            if p.kind == PlacementKind::Future { "ok" } else { "FAIL" }
        ));
        let mut inp = inp;
        inp.origin = Origin::Receive;
        out.push_str(&format!(
            "{}: a receive time stays a receive time, never a capture time\n",
            if place(&inp, &map, 1024, 128, 64).origin == Origin::Receive { "ok" } else { "FAIL" }
        ));
    }

    // Scheduled outputs: 32 samples of lead, the reserve for releases 16.
    {
        let mut q = OutputQueue::new(32);
        let mut sent: Vec<Output> = Vec::new();
        q.push(note(OutputKind::NoteOn, 500, 60, 0), 0);
        q.push(note(OutputKind::NoteOn, 400, 61, 0), 0);
        q.push(note(OutputKind::NoteOn, 500, 62, 0), 0);
        q.push(note(OutputKind::NoteOn, 500, 63, 0), 0);
        q.send(500, |e| sent.push(*e));
        out.push_str(&format!(
            "{}: deadline order, then queued order for equal deadlines (61, 60, 62, 63)\n",
            if sent.len() == 4
                && sent[0].key == 61
                && sent[1].key == 60
                && sent[2].key == 62
                && sent[3].key == 63
            {
                "ok"
            } else {
                "FAIL"
            }
        ));
        out.push_str(&format!(
            "{}: a note-on inside the lead time is refused as late\n",
            if q.push(note(OutputKind::NoteOn, 520, 64, 0), 500) == Queued::Late { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: a late note-off is still queued\n",
            if q.push(note(OutputKind::NoteOff, 510, 60, 0), 500) == Queued::Ok && q.size() == 1 {
                "ok"
            } else {
                "FAIL"
            }
        ));
        sent.clear();
        q.send(532, |e| sent.push(*e));
        out.push_str(&format!(
            "{}: and sent at now + lead (532)\n",
            if sent.len() == 1 && sent[0].deadline == 532 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: both counted late\n",
            if q.stats().late == 2 { "ok" } else { "FAIL" }
        ));
        let mut taken = 0;
        while q.push(note(OutputKind::Data, 10000 + taken as u64, 0, 0), 600) == Queued::Ok {
            taken += 1;
        }
        out.push_str(&format!(
            "{}: 240 ordinary events fill the queue but its release reserve\n",
            if taken == OutputQueue::CAPACITY - 16 { "ok" } else { "FAIL" }
        ));
        let mut releases = 0;
        while q.push(note(OutputKind::NoteOff, 20000, 1, 0), 600) == Queued::Ok {
            releases += 1;
        }
        out.push_str(&format!(
            "{}: 16 releases still fit; the overflow is counted (2 refused) and the peak is 256\n",
            if releases == 16 && q.stats().full == 2 && q.stats().peak == OutputQueue::CAPACITY {
                "ok"
            } else {
                "FAIL"
            }
        ));
    }
    // Cancellation from a boundary: future notes go; a note already sounding keeps its release, at the boundary.
    {
        let mut q = OutputQueue::new(32);
        let mut sent: Vec<Output> = Vec::new();
        q.push(note(OutputKind::NoteOn, 100, 60, 0), 0);
        q.push(note(OutputKind::NoteOff, 900, 60, 0), 0); // 60 sounds when the stop comes
        q.push(note(OutputKind::NoteOn, 600, 62, 0), 0); // queued, not yet sent
        q.push(note(OutputKind::NoteOff, 800, 62, 0), 0);
        q.push(note(OutputKind::NoteOn, 200, 64, 0), 0); // its off comes before the boundary: untouched
        q.push(note(OutputKind::NoteOff, 300, 64, 0), 0);
        q.push(note(OutputKind::NoteOn, 420, 65, 0), 0); // queued before the boundary: its off moves to it
        q.push(note(OutputKind::NoteOff, 700, 65, 0), 0);
        q.send(132, |e| sent.push(*e)); // up to 100 + lead: note 60 is on at the device
        out.push_str(&format!(
            "{}: note 60 is sent and held\n",
            if sent.len() == 1 && q.held(0, 0, 60) { "ok" } else { "FAIL" }
        ));
        let at = q.cancel(1, 160, 400); // asked for 160, but 400 + 32 is the earliest
        out.push_str(&format!(
            "{}: the cancellation takes effect at now + lead (432), not before\n",
            if at == 432 { "ok" } else { "FAIL" }
        ));
        sent.clear();
        q.send(2000, |e| sent.push(*e));
        let mut off60 = false;
        let mut on62 = false;
        let mut off65 = false;
        for e in &sent {
            off60 |= e.key == 60 && e.kind == OutputKind::NoteOff && e.deadline == 432;
            on62 |= e.key == 62;
            off65 |= e.key == 65 && e.kind == OutputKind::NoteOff && e.deadline == 432;
        }
        out.push_str(&format!(
            "{}: the sounding note 60 is released at the boundary\n",
            if off60 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: the future note 62 and its release are gone\n",
            if !on62 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: note 65, queued before the boundary, is released at it\n",
            if off65 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: nothing is left held\n",
            if !q.held(0, 0, 60) && !q.held(0, 0, 64) && !q.held(0, 0, 65) { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: an event of the old generation is refused\n",
            if q.push(note(OutputKind::NoteOn, 3000, 66, 0), 2000) == Queued::Canceled { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: one of the new generation is queued\n",
            if q.push(note(OutputKind::NoteOn, 3000, 66, 1), 2000) == Queued::Ok { "ok" } else { "FAIL" }
        ));
    }
    // The link is lost with a note and a gate held: releases for both, nothing stale kept; then the reconnect.
    {
        let mut q = OutputQueue::new(32);
        let mut sent: Vec<Output> = Vec::new();
        let mut released: Vec<Output> = Vec::new();
        let note = |kind: OutputKind, at: u64, key: u8, endpoint: u32| Output {
            kind,
            deadline: at,
            key,
            endpoint,
            ..Output::default()
        };
        q.push(note(OutputKind::NoteOn, 100, 48, 0), 0);
        q.push(note(OutputKind::GateOn, 100, 0, 3), 0);
        q.push(note(OutputKind::NoteOn, 900, 50, 0), 0);
        q.send(200, |e| sent.push(*e));
        let n = q.disconnect(1, |e| released.push(*e));
        let mut note48 = false;
        let mut gate = false;
        for e in &released {
            note48 |= e.kind == OutputKind::NoteOff && e.key == 48 && e.endpoint == 0;
            gate |= e.kind == OutputKind::GateOff && e.endpoint == 3;
        }
        out.push_str(&format!(
            "{}: a lost link gives a release for the held note and the high gate\n",
            if n == 2 && note48 && gate { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: the unsent note 50 is dropped, not played after the reconnect\n",
            if q.size() == 0 { "ok" } else { "FAIL" }
        ));
        out.push_str(&format!(
            "{}: an event of the old epoch is refused\n",
            if q.push(note(OutputKind::NoteOn, 1000, 52, 0), 300) == Queued::StaleEpoch { "ok" } else { "FAIL" }
        ));
        let fresh = Output {
            kind: OutputKind::NoteOn,
            deadline: 1000,
            key: 52,
            epoch: 1,
            ..Output::default()
        };
        out.push_str(&format!(
            "{}: one of the new epoch is queued\n",
            if q.push(fresh, 300) == Queued::Ok { "ok" } else { "FAIL" }
        ));
        let mut map = ClockMap::new(1000.0, 64.0);
        let clock = FakeClock {
            ticks_per_sample: 1000.0,
            drift_ppm: 0.0,
            offset: 42,
            jump_at: u64::MAX,
            jump: 0,
        };
        track(&mut map, &clock, 0, 4800, None);
        let generation = map.generation();
        map.reset();
        let after = FakeClock {
            ticks_per_sample: 1000.0,
            drift_ppm: 0.0,
            offset: 777777,
            jump_at: u64::MAX,
            jump: 0,
        };
        let error = track(&mut map, &after, 4800, 9600, None);
        out.push_str(&format!(
            "{}: the reconnected device's clock is mapped afresh, in a new generation\n",
            if map.generation() == generation + 1 && error < 0.01 { "ok" } else { "FAIL" }
        ));
    }

    out.push_str(if out.contains("FAIL") { "FAIL\n" } else { "PASS\n" });

    let expected = include_str!("timeline_cpp.txt");
    assert_eq!(out, expected, "the Rust timeline transcript differs from the recorded C++ output");
}